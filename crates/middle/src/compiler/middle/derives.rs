//! A generated `Show`, `Equal`, `Ordered`, `Hash`, `ToJson` and `FromJson` per
//! type.
//!
//! JavaScript walks a type descriptor at run time — `$D0`, `$D1`, and the
//! generic `$eq`/`$show`/`$json_of` that read them — because a megamorphic walk
//! is cheaper than the code a per-type expansion would ship, and artifact size
//! is what a JavaScript build is judged on. Natively neither half of that
//! holds: there is no engine to be megamorphic at, and the code is generated
//! once at compile time.
//!
//! So the native branch generates a function per type per operation, and the
//! descriptor tables do not exist in a native artifact at all.
//!
//! # What a derive *is*, after monomorphization
//!
//! There is no `derive` node in the tree. `monomorphize::structural_call`
//! has already turned every derived conformance into one of:
//!
//! * `ExprKind::Intrinsic { name: "structuralEq" | "structuralCompare" |
//!   "structuralShow" | "structuralToJson" | "structuralHash", args }`, whose
//!   **last argument is an `Int` literal naming a descriptor** — the shape the
//!   run-time walker would have read;
//! * a `FuncKind::Intrinsic` with `Func::desc` set — `json.decode` (`FromJson`)
//!   and the test runner's `report`, which are handed a descriptor rather than
//!   a value.
//!
//! This pass replaces the first with direct calls to generated functions and
//! gives the second a body: `json.decode` calls a generated decoder
//! (§ *Decoding*), and the test reporter calls a generated `Show`
//! (§ *What is scaffolded*).
//!
//! # The shape of a generated function
//!
//! One function per `(operation, structural shape)`, over the layout rather
//! than over a descriptor:
//!
//! ```text
//! eq_Point(a: Point, b: Point): Bool      = a.0 == b.0 && a.1 == b.1
//! cmp_Point(a: Point, b: Point): Order    = match cmp_I64(a.0, b.0) { .Equal => .., c => c }
//! show_Point(x: Point): Str               = "Point { x: ${show_I64(x.0)}, y: ${show_Str(x.1)} }"
//! json_Point(x: Point): Json              = .Object([("x", json_I64(x.0)), ..])
//! hash_Point(h: U64, x: Point): U64       = hash_Str(hash_I64(mix(h, 2), x.0), x.1)
//! dec_Point(j: Json, p: Str): Result<Point, DecodeError>
//!     = match j { .Object(es) => { let x = dec_I64(member(es, "x", p)?, "${p}.x")?; .. }, .. }
//! ```
//!
//! Field access is by index, which is what `middle::layout` turns into an
//! offset; nothing in a generated body reads a name at run time.
//!
//! ## Where the recursion bottoms out
//!
//! Two places, and both are deliberately small enough that a backend can
//! implement them once rather than per type.
//!
//! **Primitives** become one type-directed intrinsic each, carrying the
//! operand type in `targs`:
//!
//! | Intrinsic | Signature | Meaning |
//! |---|---|---|
//! | `derivePrimShow` | `(T) -> Str` | `$show`'s primitive arm: a `Str` is quoted and escaped, a `Char` is `'c'`, a `Float` is `$f64`, an integer is decimal |
//! | `derivePrimJson` | `(T) -> Json` | `$json_of`'s primitive arm: `Bool` to `.Bool`, `Str`/`Char` to `.Str`, numbers to `.Num` |
//! | `derivePrimHash` | `(U64, T) -> U64` | `$mix`: FNV-1a over the value's bytes, `Str` character by character |
//!
//! Equality and ordering need no intrinsic: they are `ExprKind::Prim` at the
//! primitive the descriptor names, which every backend already emits.
//!
//! That is also why SPEC 7.2's `NaN == NaN` ruling cost this pass nothing. A
//! float field lowers to `PrimOp::Eq`, which is `BinOp::Eq`, which is the one
//! place each backend spells float equality — `stencil/emit.rs`'s `Binary` at
//! `Float` and `llvm/emit.rs`'s `float_equality`. The JavaScript backend needed its own
//! edit because it does *not* come through here: `eq_decl` in
//! `backend/js/generate.rs` is a second implementation of derived equality,
//! and `agreement.rs` is the only thing that compares the two.
//!
//! **Arrays** become one helper each, taking a **code pointer to the element's
//! generated function**, because a loop is not expressible in the layer-A tree
//! and every backend has the loop already:
//!
//! | Intrinsic | Signature |
//! |---|---|
//! | `deriveArrayEq` | `([T], [T], fn(T, T) -> Bool) -> Bool` |
//! | `deriveArrayCompare` | `([T], [T], fn(T, T) -> Order) -> Order` |
//! | `deriveArrayShow` | `([T], fn(T) -> Str) -> Str` — renders `[a, b]`, separator included |
//! | `deriveArrayJson` | `([T], fn(T) -> Json) -> [Json]` — the caller wraps it in `.Array` |
//! | `deriveArrayHash` | `(U64, [T], fn(U64, T) -> U64) -> U64` — mixes the length, then each element |
//!
//! Eight names in total, and they are the entire run-time surface a derived
//! conformance needs. It is stated here because this pass is the only thing
//! that emits them. `middle::lower` builds every `deriveArray*` loop
//! (`lower/lists.rs`), and the backends answer the rest.
//!
//! ## Agreement with JavaScript
//!
//! The generated walk mirrors `backend/js/runtime.js` step for step — including
//! that a struct or tuple mixes its field *count* into a hash before its
//! fields, and that an enum with payloads mixes its arity and its tag. A
//! program that prints `x.hash()` prints the same number on both backends, and
//! the conformance suite is what would notice if it stopped doing so. Where
//! JavaScript's own representation leaks into its answer — `Some(None)` is a
//! sentinel object there and a niche-encoded pointer natively — the native side
//! follows the *value* rather than silently reproducing the divergence.
//!
//! # Sharing
//!
//! One function per **shape**, not per type: `struct Meters(I64)` and
//! `struct Seconds(I64)` share `equal`, `cmp` and `hash`, because a derived
//! comparison reads offsets and the two layouts are identical — layout is
//! declaration order with natural alignment and no reordering, so "same field
//! types in the same order" *is* "same layout". `show` and `toJson` print
//! names, so their shape key carries the names and the two do not share.
//!
//! The parameter type recorded on a shared function names whichever of the
//! sharing types was reached first. That is deliberate and is safe for exactly
//! the reason above; a backend that keyed on nominal identity rather than on
//! layout would be the thing that broke, and `layout::of` is not that.
//!
//! # Decoding
//!
//! `json.decode(ctx, value)` gets the body `dec_T(value, "$")`, and `dec_T`
//! is `runtime.js`'s `$json_into` at one shape: the same mapping, and on
//! failure the same `DecodeError` with the same path and the same words. The
//! path is the second parameter, so a nested decoder is handed `"${p}.x"` or
//! `"${p}[0]"`.
//!
//! The types a decoder names come off the `json.decode` it answers —
//! `Json` is its parameter, and `Result` and `DecodeError` are its result —
//! plus `Option`, which indexing a list answers and which
//! `monomorphize::Shapes::option` carries. Three helpers are minted once
//! ([`Helper`]), and a list decodes in a loop of its own
//! ([`Generator::decode_each`]).
//!
//! `ToJson::toJson` called on a primitive itself (`str.toJson`) is an
//! intrinsic too, and gets `derivePrimJson` as its body.
//!
//! # What is scaffolded
//!
//! * **The test reporter.** `testing_assert.report` is handed a descriptor the
//!   same way, and this pass answers it in place: where a `Show` was generated
//!   at that descriptor's type, `reporter_body` gives the intrinsic a body that
//!   calls it, so what reaches the runtime is a rendered `Str` rather than a
//!   value and a walk. Only a descriptor with no generated `Show` is left as it
//!   arrived.
//!
//! # The JavaScript path
//!
//! This pass runs from `middle::native` and nowhere else. `middle::run` — what
//! the JavaScript backend is handed — does not call it, so `$D0` and the
//! generic walkers remain exactly what a JavaScript artifact contains.
//! `derives::tests::the_js_path_still_carries_descriptor_walks` is the guard.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "every counter here is bounded by something already in memory: a \
              field index within one descriptor, a variant index within one \
              enum, a local index within one generated function. The one \
              subtraction is a `saturating_sub` on a path depth."
)]

use crate::compiler::backend::intrinsic_keys;
use crate::compiler::middle::flags;
use crate::compiler::middle::lower;
use crate::compiler::middle::monomorphize::{
    self, short_hash, Desc, DescVariant, Func, FuncKind, Program,
};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    self, Arm, Expr, ExprKind, FieldPat, PatKind, Pattern, PrimOp, TemplatePart,
};
use crate::compiler::semantics::types::{
    FieldId, FuncIdx, LocalId, Prim, Ty, TyConId, TyKind, VariantId,
};
use crate::diagnostics::{Invariant as _, Span};
use crate::hash::Map as HashMap;

/// FNV-1a's offset basis, which is where `$hash` starts. Written here as well
/// as in `runtime.js` because the two have to agree and neither can import the
/// other.
const HASH_SEED: u128 = 0x811c_9dc5;

/// The most variants a derived `compare` matches pairwise. Past it, the two
/// tags are ranked and the ranks compared ([`Generator::compare_enum`]).
const RANKED_COMPARE_MIN: usize = 8;

/// The most payload fields a derived function binds on entering a variant's
/// arm. Past it, the payload is read this many fields at a time, where they're
/// used ([`Generator::payload`]). One at a time re-tests the tag per field, and
/// `opt`'s jump threading is quadratic in those tests.
const EAGER_FIELDS_MAX: usize = 8;

/// The six operations a `derive` can stand for, once monomorphization has
/// resolved it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Op {
    Eq,
    Compare,
    Show,
    ToJson,
    Hash,
    /// Reached through `json.decode` rather than through a call site, so it is
    /// not in [`Op::all`].
    FromJson,
}

impl Op {
    /// The intrinsic name monomorphization left at a call site.
    pub fn intrinsic(self) -> &'static str {
        match self {
            Op::Eq => "structuralEq",
            Op::Compare => "structuralCompare",
            Op::Show => "structuralShow",
            Op::ToJson => "structuralToJson",
            Op::Hash => "structuralHash",
            Op::FromJson => JSON_DECODE,
        }
    }

    /// The short tag in a generated symbol.
    fn tag(self) -> &'static str {
        match self {
            Op::Eq => "eq",
            Op::Compare => "cmp",
            Op::Show => "show",
            Op::ToJson => "json",
            Op::Hash => "hash",
            Op::FromJson => "dec",
        }
    }

    /// Whether the operation *prints* names, which is what decides whether two
    /// layout-identical types may share one generated function.
    fn reads_names(self) -> bool {
        matches!(self, Op::Show | Op::ToJson | Op::FromJson)
    }

    /// How many values of the described type the generated function takes.
    /// `Hash` takes one, behind an accumulator.
    fn values(self) -> usize {
        match self {
            Op::Eq | Op::Compare => 2,
            Op::Show | Op::ToJson | Op::Hash => 1,
            // It makes one rather than taking one.
            Op::FromJson => 0,
        }
    }

    pub fn all() -> [Op; 5] {
        [Op::Eq, Op::Compare, Op::Show, Op::ToJson, Op::Hash]
    }
}

/// One generated function.
#[derive(Clone, Debug)]
pub struct Instance {
    pub op: Op,
    /// The descriptor the shape came from — the first one to reach this
    /// instance, when several share it.
    pub desc: usize,
    pub func: FuncIdx,
    /// The key two shapes have to agree on to share a function.
    pub shape: String,
}

/// What the pass did.
///
/// Returned rather than stored: the pass writes its answers into the program
/// itself, and this is the record of *which* answers it wrote. `middle::native`
/// drops it — nothing downstream reads a row — and what keeps every field here
/// is this pass's own tests, which are where "one function per shape" is
/// checked at all.
#[derive(Default, Debug)]
pub struct Derives {
    /// Every generated function, in generation order.
    pub instances: Vec<Instance>,
    /// Descriptors `json.decode` was handed, each of which gets a decoder.
    pub from_json: Vec<usize>,
}

/// Adds one derived function per shape per structural operation the program
/// reaches, and rewrites every derive call site to a direct call.
pub fn run(program: &mut Program) -> Derives {
    let mut out = Derives::default();
    let Found {
        wanted,
        users,
        prims,
        results,
    } = collect(program, &mut out);
    let mut g = Generator::new(program, out, prims, results);
    for (op, desc) in wanted {
        g.request(op, desc);
    }
    for desc in g.out.from_json.clone() {
        g.request(Op::FromJson, desc);
    }
    g.drain();
    let built = g.finish();
    let forwards = forwards(&built);
    program.funcs = built.funcs;
    route_cells(program, &built.routed);
    let kept = rewrite(
        program,
        &users,
        &built.routed,
        &built.hash_ty,
        built.root.as_ref(),
        &forwards,
    );
    if !forwards.is_empty() {
        fold_forwards(
            program,
            built.base,
            &built.out.instances,
            &built.inits,
            &forwards,
            kept,
        );
    }
    for f in &mut program.funcs {
        prim_to_json_body(f);
    }
    built.out
}

/// Gives `ToJson::toJson` at a primitive — `str.toJson`, `number.U8.toJson` —
/// the body `derivePrimJson(self)`, which is the leaf a derived `ToJson`
/// reaches at a field of that type. A number's is `.Num(derivePrimShow(self))`
/// instead, because a number keeps its text.
fn prim_to_json_body(f: &mut Func) {
    let Some(prim) = f.intrinsic_key().and_then(intrinsic_keys::prim_to_json) else {
        return;
    };
    let this = *f.params.first().or_ice("`toJson` takes `self`");
    let ty = f.locals.get(this).ty;
    let x = Expr::new(ExprKind::Local(this), ty, Span::NONE);
    let ret = f.ret;
    let body = if intrinsic_keys::json_arm(prim).is_none() {
        let str_ty = Ty::con(Prim::Str.con(), []);
        let text = ExprKind::Intrinsic {
            name: Name::new("derivePrimShow"),
            targs: Box::new([ty]),
            args: vec![x],
        };
        ExprKind::EnumLit {
            con: ret.head().or_ice("`toJson` answers `Json`"),
            targs: Vec::new(),
            variant: VariantId::JSON_NUM,
            args: vec![Expr::new(text, str_ty, Span::NONE)],
        }
    } else {
        ExprKind::Intrinsic {
            name: Name::new("derivePrimJson"),
            targs: Box::new([ty]),
            args: vec![x],
        }
    };
    f.set_body(Expr::new(body, ret, Span::NONE));
}

/// Records, per reactive cell type, the generated `Equal` a backend hands the
/// graph.
///
/// The intrinsic carries the *descriptor* (`monomorphize::build_fn`) and the
/// backend has a *type*, so this is the one place the two are both in hand:
/// `desc_index` read backwards is what turns one into the other, and the route
/// is what generation produced for it. A cell whose type declined generation —
/// an opaque, or a shape with no structure to walk — simply has no row, and the
/// runtime falls back to comparing the bytes.
fn route_cells(program: &mut Program, routed: &HashMap<(Op, usize), FuncIdx>) {
    let wanted: Vec<usize> = program
        .funcs
        .iter()
        .filter(|f| {
            f.intrinsic_key()
                .is_some_and(|k| monomorphize::CELL_VALUE_KEYS.contains(&k))
        })
        .filter_map(|f| f.desc)
        .collect();
    let ty_of = types_of(program);
    let mut rows: Vec<(Ty, FuncIdx)> = Vec::new();
    for desc in wanted {
        let Some((func, ty)) = routed.get(&(Op::Eq, desc)).zip(ty_of.get(&desc)) else {
            continue;
        };
        rows.push((*ty, *func));
    }
    // A cell whose type reaches a hand-written `Equal` already has the
    // comparison `monomorphize` generated for it, which this one would miss.
    for (ty, func) in rows {
        program.cell_equal.entry(ty).or_insert(func);
    }
}

/// Each descriptor's index to the type it describes: `desc_index` read
/// backwards.
fn types_of(program: &Program) -> HashMap<usize, Ty> {
    program.desc_index.iter().map(|(ty, i)| (*i, *ty)).collect()
}

/// What generation produced, before it is spliced into the program.
struct Built {
    funcs: Dense<FuncIdx, Func>,
    /// Where the generated functions start in `funcs`.
    base: usize,
    routed: HashMap<(Op, usize), FuncIdx>,
    /// The type `Hash` accumulates in, needed for the seed at a call site.
    hash_ty: Ty,
    /// What `json.decode` hands a decoder after the document: the path `$`
    /// ([`Generator::path`]) and an empty suffix.
    root: Option<[Expr; 2]>,
    out: Derives,
    /// The loops over a list [`Generator::list_init`] minted for equality
    /// and ordering, which call comparisons as an instance does.
    inits: Vec<FuncIdx>,
}

// ---------------------------------------------------------------------------
// Finding the call sites
// ---------------------------------------------------------------------------

/// What [`collect`]'s one walk of every body finds.
#[derive(Default)]
struct Found {
    /// Every `(operation, descriptor)` the program asks for, deduplicated and
    /// in a deterministic order.
    wanted: Vec<(Op, usize)>,
    /// The functions whose bodies hold a structural intrinsic: the ones
    /// [`rewrite`] has anything to do in.
    users: Vec<FuncIdx>,
    /// The first type each primitive is written at, for [`Env::discover`].
    prims: HashMap<Prim, Ty>,
    /// The first type each operation answers at a call site.
    results: HashMap<Op, Ty>,
}

/// Walks every body once for what this pass needs of it ([`Found`]).
///
/// Also fills in the two places a descriptor reaches an *intrinsic function*
/// rather than an expression, which this pass reports rather than rewrites.
fn collect(program: &Program, out: &mut Derives) -> Found {
    let mut found = Found::default();
    let push = |op: Op, d: usize, wanted: &mut Vec<(Op, usize)>| {
        if !wanted.contains(&(op, d)) {
            wanted.push((op, d));
        }
    };
    for (i, f) in program.funcs.entries() {
        if let (Some(key), Some(d)) = (f.intrinsic_key(), f.desc) {
            // One `json.decode` instance per decoded type, and one descriptor
            // per type.
            if key == JSON_DECODE {
                out.from_json.push(d);
            } else if monomorphize::CELL_VALUE_KEYS.contains(&key) {
                // A reactive cell's value type: what the graph compares a write
                // against, so that writing a value equal to the one already
                // there re-runs nothing. `monomorphize::build_fn` put the
                // descriptor here for exactly this.
                push(Op::Eq, d, &mut found.wanted);
            } else {
                push(Op::Show, d, &mut found.wanted);
            }
        }
        let Some(body) = f.body() else { continue };
        crate::profile::work(crate::profile::Work::BodiesWalkedForDerives, 1);
        let mut uses = false;
        let Found {
            wanted,
            prims,
            results,
            ..
        } = &mut found;
        typed::walk(body, &mut |e| match &e.kind {
            // A literal is the cheapest place to learn a primitive's type, and
            // the three that name their own primitive unambiguously are the
            // three a generated body writes.
            ExprKind::Str(_) => {
                prims.entry(Prim::Str).or_insert(e.ty);
            }
            ExprKind::Bool(_) => {
                prims.entry(Prim::Bool).or_insert(e.ty);
            }
            ExprKind::Char(_) => {
                prims.entry(Prim::Char).or_insert(e.ty);
            }
            ExprKind::Prim { prim, args: a, .. } => {
                let [a, _] = &**a;
                prims.entry(*prim).or_insert(a.ty);
            }
            ExprKind::Unary { prim, arg: a, .. } => {
                prims.entry(prim.prim()).or_insert(a.ty);
            }
            ExprKind::Intrinsic { name, args, .. } => {
                let Some(op) = Op::all().into_iter().find(|o| *name == o.intrinsic()) else {
                    return;
                };
                uses = true;
                results.entry(op).or_insert(e.ty);
                // `monomorphize::structural_call` passes the descriptor last.
                push(
                    op,
                    descriptor_arg(args).or_ice("a structural intrinsic names its descriptor"),
                    wanted,
                );
            }
            _ => {}
        });
        if uses {
            found.users.push(i);
        }
    }
    found
}

/// The descriptor `structural_call` appended to the argument list.
fn descriptor_arg(args: &[Expr]) -> Option<usize> {
    match args.last().map(|a| &a.kind) {
        Some(ExprKind::Int(v, false)) => usize::try_from(v.get()).ok(),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The types a generated body needs
// ---------------------------------------------------------------------------

/// The type information this pass has, which is a `Program` and no `Tables`.
///
/// Everything below is *learned from the program itself*: the type a
/// descriptor describes is `desc_index` read backwards, and the result type of
/// each operation is the type of a call site that asked for it. That is enough
/// precisely because a generated function is only ever needed where a call site
/// exists.
///
/// The one thing a *call site* cannot answer is a primitive a generated body
/// needs and the program never mentions — a `Bool` in a program that derives
/// `Ordered` and no `Equal` — and `Program::shapes` closes it, because it is every
/// declared type rather than the reached ones. [`Environment::discover`] reads it last,
/// so it fills gaps and overrides nothing.
struct Env {
    /// Descriptor index to the type it describes.
    ty_of: HashMap<usize, Ty>,
    /// Each primitive's type, by `Prim` discriminant.
    prims: [Ty; 16],
    /// The result type of each operation, from a call site.
    result: HashMap<Op, Ty>,
    /// `Json`'s variant order, if the program described the type; otherwise the
    /// order `core/json` declares.
    json_variants: Dense<VariantId, String>,
    /// What a decoder spells, where the program calls `json.decode`.
    decoding: Option<Decoding>,
    /// `Option`, which indexing a list returns.
    option: Option<TyConId>,
}

/// The types a generated decoder names, read off the `json.decode` it answers:
/// `decode(ctx, value: Json): Result<T, DecodeError>`.
#[derive(Clone, Copy)]
struct Decoding {
    json: Ty,
    result: TyConId,
    error: Ty,
}

impl Decoding {
    fn of(program: &Program) -> Option<Decoding> {
        let f = program
            .funcs
            .iter()
            .find(|f| f.intrinsic_key() == Some(JSON_DECODE))?;
        let json = f.locals.get(*f.params.get(1)?).ty;
        let (result, args) = match f.ret.kind() {
            TyKind::Con(result, args) => Some((*result, args)),
            _ => None,
        }?;
        let error = *args.get(1)?;
        Some(Decoding {
            json,
            result,
            error,
        })
    }
}

/// `core/json`'s declaration order, which `runtime.js` also hard-codes and for
/// the same reason: a walker that builds a library type without the library's
/// help has to know its tags.
const JSON_VARIANTS: [&str; 6] = ["Null", "Bool", "Num", "Str", "Array", "Object"];

impl Env {
    /// `prim_of` and `result` are what [`collect`] read off the bodies. A
    /// descriptor's type overrides a body's.
    fn discover(
        program: &Program,
        mut prim_of: HashMap<Prim, Ty>,
        mut result: HashMap<Op, Ty>,
    ) -> Env {
        let ty_of = types_of(program);
        let mut described: HashMap<Prim, Ty> = HashMap::default();
        for (i, d) in program.descriptors.iter().enumerate() {
            if let (Desc::Prim(p), Some(ty)) = (d, ty_of.get(&i)) {
                described.entry(*p).or_insert_with(|| *ty);
            }
        }
        prim_of.extend(described);
        let mut json_variants: Dense<VariantId, String> = Dense::new();
        // `Str` is needed for an object key even in a program that never shows
        // anything, and `Show`'s result is a `Str`.
        if let Some(s) = result.get(&Op::Show).cloned() {
            prim_of.entry(Prim::Str).or_insert(s);
        }
        // And the other direction, for the same identity. A test suite asks for
        // `Show` at every type it asserts on without ever calling `show`, so
        // there is no `structuralShow` call site to read the result type from —
        // rendering a failure is the runner's, not the program's. A program
        // that names a `Str` anywhere can answer one, and every assertion names
        // its kind as a literal.
        if let Some(s) = prim_of.get(&Prim::Str).cloned() {
            result.entry(Op::Show).or_insert(s);
        }
        // The tags of `Json`, from the program where it described the type.
        for (i, d) in program.descriptors.iter().enumerate() {
            let Desc::Enum { name, variants } = d else {
                continue;
            };
            if name != "Json" {
                continue;
            }
            let is_json = result
                .get(&Op::ToJson)
                .and_then(|t| t.head())
                .zip(ty_of.get(&i).and_then(|t| t.head()))
                .is_some_and(|(a, b)| a == b);
            if is_json {
                json_variants = variants.iter().map(|v| v.name.clone()).collect();
            }
        }
        if json_variants.is_empty() {
            json_variants = JSON_VARIANTS.iter().map(|s| (*s).to_string()).collect();
        }
        // Whatever is still missing is the primitive's own constructor, which
        // every program declares (`Tables::default`). That answers where the
        // readings above cannot: a program that derives `Ordered` and never asks
        // for `==`, never writes a `Bool` literal and never spells a comparison
        // of its own has no `structuralEq` call site and no literal to read
        // one from, and its generated `compare` was then built with conditions
        // of type `Ty::Error` — reported by the verifier as "branches on a
        // value that is not a Bool" (buri-lang/buri#27).
        //
        // Last, not first, so that every type this pass used to learn from the
        // program is still the one it learns: `Str` and `Template` are two
        // constructors over the same primitive (`middle::lower`), and which of
        // them a body means is a question only the body answers.
        let prims = Prim::all().map(|p| prim_of.get(&p).copied().unwrap_or(Ty::con(p.con(), [])));
        // `Equal` answers a `Bool`, and a program can hold a signal without
        // ever writing a comparison of its own — nothing in
        // `web.navigate(ctx, path)` is an `==`. The cutoff's comparison is
        // generated for such a program all the same, so where no call site
        // named the result type it comes off the primitive.
        let b = Prim::Bool.pick(&prims);
        result.entry(Op::Eq).or_insert(b);
        Env {
            ty_of,
            prims,
            result,
            json_variants,
            decoding: Decoding::of(program),
            option: program.shapes.option,
        }
    }

    fn ty(&self, desc: usize) -> Option<&Ty> {
        self.ty_of.get(&desc)
    }

    fn result(&self, op: Op) -> Option<&Ty> {
        self.result.get(&op)
    }

    fn json_variant(&self, name: &str) -> Option<VariantId> {
        self.json_variants.position(|v| v == name)
    }
}

// ---------------------------------------------------------------------------
// Support: which shapes can be generated at all
// ---------------------------------------------------------------------------

/// Whether each descriptor has a structure a generated function can walk.
///
/// A least fixpoint over "unsupported": an `Opaque` descriptor,
/// or one whose type the program does not name, poisons everything that
/// reaches it. A *cycle* is supported — a recursive type's generated function
/// calls itself, which is exactly what the reserved-slot-first construction
/// below is for.
fn support(program: &Program, env: &Env) -> Vec<bool> {
    let mut ok: Vec<bool> = program
        .descriptors
        .iter()
        .enumerate()
        .map(|(i, d)| !matches!(d, Desc::Opaque(_)) && env.ty(i).is_some())
        .collect();
    let mut changed = true;
    while changed {
        let next: Vec<bool> = ok
            .iter()
            .zip(&program.descriptors)
            .map(|(here, d)| {
                *here
                    && children(d)
                        .into_iter()
                        .all(|c| ok.get(c).copied().unwrap_or(false))
            })
            .collect();
        changed = next != ok;
        ok = next;
    }
    ok
}

/// The descriptors one descriptor names directly.
fn children(d: &Desc) -> Vec<usize> {
    match d {
        Desc::Prim(_) | Desc::Unit | Desc::Opaque(_) => Vec::new(),
        Desc::Struct { fields, .. } | Desc::Flags { fields, .. } => {
            fields.iter().filter(|f| !f.ghost).map(|f| f.ty).collect()
        }
        Desc::Enum { variants, .. } => variants
            .iter()
            .flat_map(|v| v.fields.iter().map(|f| f.ty))
            .collect(),
        Desc::Array(e) | Desc::Option(e) | Desc::Members { list: e, .. } => vec![*e],
        Desc::Tuple(es) => es.as_slice().to_vec(),
    }
}

/// Which descriptors lie on a cycle, so a value of one can hold another of
/// its own type: Tarjan's strongly connected components, walked from each
/// descriptor as it is first asked about, so every descriptor and edge is
/// visited once however many are asked.
#[derive(Default)]
struct Cycles {
    nodes: HashMap<usize, Visit>,
    /// The descriptors whose component is still open, in visit order.
    stack: Vec<usize>,
    visited: u32,
}

/// One descriptor in [`Cycles`].
#[derive(Default, Clone, Copy)]
struct Visit {
    /// Its visit number, from 1.
    order: u32,
    /// The least visit number it reaches on the stack.
    low: u32,
    /// Whether it is on the stack.
    open: bool,
    /// The answer, once its component is complete.
    cyclic: bool,
    /// Its component's visit number, once that is complete.
    component: u32,
}

impl Cycles {
    fn recursive(&mut self, descs: &[Desc], desc: usize) -> bool {
        if !self.nodes.contains_key(&desc) {
            self.walk(descs, desc);
        }
        self.nodes.get(&desc).is_some_and(|v| v.cyclic)
    }

    /// Which component `desc` is in: two descriptors share one exactly where
    /// each reaches the other.
    fn component(&mut self, descs: &[Desc], desc: usize) -> u32 {
        if !self.nodes.contains_key(&desc) {
            self.walk(descs, desc);
        }
        self.nodes.get(&desc).map_or(0, |v| v.component)
    }

    fn enter(&mut self, descs: &[Desc], d: usize, work: &mut Vec<(usize, Vec<usize>, usize)>) {
        self.visited += 1;
        let (order, low, open, cyclic) = (self.visited, self.visited, true, false);
        self.nodes.insert(
            d,
            Visit {
                order,
                low,
                open,
                cyclic,
                component: 0,
            },
        );
        self.stack.push(d);
        work.push((d, descs.get(d).map(children).unwrap_or_default(), 0));
    }

    fn walk(&mut self, descs: &[Desc], root: usize) {
        let mut work = Vec::new();
        self.enter(descs, root, &mut work);
        while let Some((d, kids, at)) = work.last_mut() {
            let d = *d;
            if let Some(&k) = kids.get(*at) {
                *at += 1;
                match self.nodes.get(&k).copied() {
                    None => self.enter(descs, k, &mut work),
                    Some(seen) => {
                        if seen.open {
                            let me = self.nodes.entry(d).or_default();
                            me.low = me.low.min(seen.order);
                            me.cyclic |= k == d;
                        }
                    }
                }
                continue;
            }
            work.pop();
            let me = self.nodes.get(&d).copied().unwrap_or_default();
            if let Some((parent, _, _)) = work.last() {
                let up = self.nodes.entry(*parent).or_default();
                up.low = up.low.min(me.low);
            }
            if me.low == me.order {
                let from = self.stack.iter().rposition(|&x| x == d).unwrap_or(0);
                let several = self.stack.len() - from > 1;
                for x in self.stack.drain(from..) {
                    let v = self.nodes.entry(x).or_default();
                    v.open = false;
                    v.cyclic |= several;
                    v.component = me.order;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Generation
// ---------------------------------------------------------------------------

/// One piece of a generated template: literal text, or an expression that is
/// a `Str` already. Every hole a generated body writes is shown by the time it
/// lands here, so none of them is a [`TemplatePart::Shown`].
enum Part {
    Text(String),
    Str(Expr),
    /// A value of the described type, which its worker appends
    /// ([`Generator::show`]).
    Into(usize, Expr),
}

/// Adjacent literal text as one part: a field name and the separator before it
/// are written separately and are one string.
fn merge(parts: Vec<Part>) -> Vec<Part> {
    let mut merged: Vec<Part> = Vec::new();
    for p in parts {
        match (merged.last_mut(), p) {
            (Some(Part::Text(prev)), Part::Text(next)) => prev.push_str(&next),
            (_, p) => merged.push(p),
        }
    }
    merged
}

/// Where a worker renders ([`Generator::show`]): the string so far, and the
/// closing text still owed after the value, innermost last.
#[derive(Clone)]
struct Sink {
    acc: Expr,
    close: Expr,
}

/// One side's pattern bindings: each field's index, local and type.
type Binds = Vec<(FieldId, LocalId, Ty)>;

/// How a derived function reads variant `vi`'s payload out of each of its
/// sides: the arm's patterns, one per side, and the fields they bind.
struct Payload {
    ty: Ty,
    vi: VariantId,
    sides: Vec<Expr>,
    /// Each field's id, descriptor and type.
    fields: Vec<(FieldId, usize, Ty)>,
    patterns: Vec<Pattern>,
    /// Each field's value on every side, or `None` where the patterns bind
    /// nothing and [`Generator::read`] reads the fields where they're used.
    bound: Option<Vec<Vec<Expr>>>,
}

impl Payload {
    /// The runs of fields the payload is read in: all of them where the arm
    /// binds them, and [`EAGER_FIELDS_MAX`] at a time where it doesn't.
    fn runs(&self) -> Vec<std::ops::Range<usize>> {
        let n = self.fields.len();
        let step = if self.bound.is_some() {
            n.max(1)
        } else {
            EAGER_FIELDS_MAX
        };
        (0..n)
            .step_by(step)
            .map(|start| start..n.min(start + step))
            .collect()
    }
}

/// One generated function under construction: its locals, and the parameters
/// among them.
struct Frame {
    locals: typed::Locals,
    params: Vec<LocalId>,
}

impl Frame {
    fn new() -> Frame {
        Frame {
            locals: typed::Locals::new(),
            params: Vec::new(),
        }
    }

    fn local(&mut self, name: &str, ty: &Ty) -> LocalId {
        self.locals.push(typed::Local {
            name: Name::new(name),
            ty: *ty,
            span: Span::NONE,
        })
    }

    fn param(&mut self, name: &str, ty: &Ty) -> LocalId {
        let id = self.local(name, ty);
        self.params.push(id);
        id
    }
}

struct Generator {
    descs: std::rc::Rc<Vec<Desc>>,
    /// The module each descriptor's type is declared in, from
    /// [`Program::desc_modules`]. A generated function's debug name is
    /// qualified with it, which is what puts it in that module's codegen unit.
    modules: Vec<Option<String>>,
    env: Env,
    ok: Vec<bool>,
    /// Where the generated functions start in `funcs`.
    base: usize,
    /// The program's functions, taken out of it while the pass adds to them.
    funcs: Dense<FuncIdx, Func>,
    /// Shape key to the function that implements it.
    shared: HashMap<String, FuncIdx>,
    /// Symbol to the shape it was minted for, so that two shapes whose hashes
    /// collide cannot be given one symbol and one body.
    taken: HashMap<String, String>,
    /// `(op, descriptor)` to the function that serves it.
    routed: HashMap<(Op, usize), FuncIdx>,
    /// Instances whose body is still to be built.
    queue: Vec<(Op, usize, FuncIdx)>,
    /// Arity to the shared string joiner of that arity ([`Generator::joiner`]).
    joiners: HashMap<usize, FuncIdx>,
    /// A generated `show` or `toJson` to its worker ([`Generator::worker`]).
    workers: HashMap<FuncIdx, FuncIdx>,
    /// The loop that fills the `Json` values a worker left open
    /// ([`Generator::fill`]), once minted.
    filler: Option<FuncIdx>,
    /// An operation at a list's element to the loop over all but the list's
    /// last element ([`Generator::list_init`]).
    inits: HashMap<(Op, usize), FuncIdx>,
    /// Whether a key reads names, and a descriptor, to what stands for its key
    /// in another's ([`Generator::component_key`]).
    component_keys: HashMap<(bool, usize), String>,
    /// A hash of keys to the keys with that hash ([`Generator::component_key`]).
    keys_hashed: HashMap<u64, Vec<String>>,
    /// Workers whose body is still to be built, with their operation and
    /// descriptor.
    work: Vec<(Op, usize, FuncIdx)>,
    /// Which descriptors are [`Generator::recursive`], found as asked.
    cycles: Cycles,
    /// `str.concat` as a function ([`Generator::concat`]), once minted.
    concat: Option<FuncIdx>,
    /// The loop that appends a worker's closing text ([`Generator::flush`]),
    /// once minted.
    flush: Option<FuncIdx>,
    /// The three helpers every decoder shares ([`Generator::helper`]).
    helpers: HashMap<Helper, FuncIdx>,
    /// The runtime functions decoders call ([`Generator::rt`]), one per
    /// operation and types. Their count numbers their symbols.
    runtime: HashMap<(String, Vec<Ty>, Ty), FuncIdx>,
    out: Derives,
}

/// A function every generated decoder shares, minted on first use.
///
/// A `Path` is `[(Str, Json)]` ([`Generator::path_of`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Helper {
    /// `found(j: Json): Str` — what the document held, for the message.
    Found,
    /// `wrong(p: Path, wanted: Str, j: Json): DecodeError`.
    Wrong,
    /// `member(es: [(Str, Json)], key: Str, p: Path, i: Int): Result<Json, DecodeError>`.
    Member,
    /// `text(p: Path, acc: [Str]): Str` — the path `p` written out
    /// ([`Generator::path_of`]), with `acc` the parts after it, last first.
    Text,
    /// `at(p: Path, suffix: Str): Path` — the path `p` with `suffix` after it
    /// ([`Generator::path_of`]).
    At,
}

impl Generator {
    fn new(
        program: &mut Program,
        out: Derives,
        prims: HashMap<Prim, Ty>,
        results: HashMap<Op, Ty>,
    ) -> Generator {
        let env = Env::discover(program, prims, results);
        let ok = support(program, &env);
        Generator {
            descs: std::rc::Rc::new(program.descriptors.clone()),
            modules: program.desc_modules.clone(),
            env,
            ok,
            base: program.funcs.len(),
            funcs: std::mem::take(&mut program.funcs),
            shared: HashMap::default(),
            taken: HashMap::default(),
            routed: HashMap::default(),
            queue: Vec::new(),
            joiners: HashMap::default(),
            workers: HashMap::default(),
            inits: HashMap::default(),
            component_keys: HashMap::default(),
            keys_hashed: HashMap::default(),
            work: Vec::new(),
            cycles: Cycles::default(),
            concat: None,
            flush: None,
            filler: None,
            helpers: HashMap::default(),
            runtime: HashMap::default(),
            out,
        }
    }

    /// Drops any instance whose body could not be built, so that no call site
    /// is ever rewritten to a function that is still `Unbuilt`. `support`
    /// should have ruled all of these out already; this is what makes "should"
    /// unnecessary to trust.
    fn finish(mut self) -> Built {
        let unbuilt: Vec<FuncIdx> = self
            .funcs
            .entries()
            .skip(self.base)
            .filter(|(_, f)| matches!(f.kind, FuncKind::Unbuilt))
            .map(|(i, _)| i)
            .collect();
        self.routed.retain(|_, f| !unbuilt.contains(f));
        self.out.instances.retain(|i| !unbuilt.contains(&i.func));
        let hash_ty = self.result_ty(Op::Hash);
        let root = self.env.decoding.and_then(|d| {
            let null = self.enum_lit(&d.json, self.env.json_variant("Null")?, Vec::new())?;
            Some([self.member(self.str_lit("$"), null), self.str_lit("")])
        });
        Built {
            root,
            funcs: self.funcs,
            base: self.base,
            routed: self.routed,
            hash_ty,
            out: self.out,
            inits: self
                .inits
                .iter()
                .filter(|((op, _), _)| matches!(op, Op::Eq | Op::Compare))
                .map(|(_, f)| *f)
                .collect(),
        }
    }

    fn desc(&self, i: usize) -> Option<&Desc> {
        self.descs.get(i)
    }

    /// Asks for one instance, generating it — and everything it reaches — if it
    /// is not already there.
    fn request(&mut self, op: Op, desc: usize) -> Option<FuncIdx> {
        if let Some(f) = self.routed.get(&(op, desc)) {
            return Some(*f);
        }
        if !self.ok.get(desc).copied().unwrap_or(false) {
            return None;
        }
        let ret = self.op_ret(op, desc)?;
        // `ToJson` writes object keys and `FromJson` reads them, so both need
        // `Str` as well.
        let shape = self.shape_key(op, desc);
        if let Some(f) = self.shared.get(&shape).copied() {
            self.routed.insert((op, desc), f);
            return Some(f);
        }
        // The slot is reserved *before* the body is built, so a recursive type
        // finds itself rather than recursing forever.
        let name = self.symbol(op, desc, &shape);
        // Qualified with the module that declares the type, so that
        // `lower::unit_module` puts the function in that module's codegen unit.
        // Unqualified, every derived function in the program is in `root`,
        // which at 118k lines was 65x the median unit and was invalidated by
        // any new derive anywhere.
        let debug_name = match self.modules.get(desc).and_then(Option::as_ref) {
            Some(module) => format!("{module}:{name}"),
            None => name.clone(),
        };
        let idx = self.funcs.push(Func {
            symbol: name.clone(),
            debug_name,
            params: Vec::new(),
            locals: typed::Locals::new(),
            kind: FuncKind::Unbuilt,
            ret,
            desc: None,
            env: false,
            span: Span::NONE,
        });
        self.shared.insert(shape.clone(), idx);
        self.routed.insert((op, desc), idx);
        self.out.instances.push(Instance {
            op,
            desc,
            func: idx,
            shape,
        });
        self.queue.push((op, desc, idx));
        Some(idx)
    }

    /// What the instance at `desc` answers. Every operation but `FromJson`
    /// answers one type whatever it is at; a decoder answers
    /// `Result<T, DecodeError>` at its own `T`.
    fn op_ret(&self, op: Op, desc: usize) -> Option<Ty> {
        match op {
            Op::FromJson => self.decoded(&self.ty_of(desc)),
            _ => self.env.result(op).cloned(),
        }
    }

    /// A stable, readable symbol. Two shapes that share a function share the
    /// name of whichever reached it first, which is the same rule
    /// `monomorphize` uses for an instantiation.
    ///
    /// The tail is a hash of the *shape*, never the descriptor index. A
    /// descriptor index is a program-global interning position, so a new type
    /// described anywhere renamed every derived function after it — and the
    /// symbol is what the `codegen` key renders a callee by, so that renaming
    /// invalidated every unit that calls one. The shape is what decides which
    /// functions are the same function, so it is the identity the name should
    /// carry.
    ///
    /// A symbol names exactly one body: on the hash collision that would give
    /// two shapes one name, the descriptor index disambiguates, and a symbol
    /// with a fifth `$` cannot equal one with four.
    fn symbol(&mut self, op: Op, desc: usize, shape: &str) -> String {
        let base = match self.desc(desc) {
            Some(Desc::Struct { name, .. })
            | Some(Desc::Enum { name, .. })
            | Some(Desc::Flags { name, .. }) => name.clone(),
            Some(Desc::Prim(p)) => p.name().to_string(),
            Some(Desc::Members { .. }) => "IndexSet".to_string(),
            Some(Desc::Array(_)) => "list".to_string(),
            Some(Desc::Tuple(_)) => "tuple".to_string(),
            Some(Desc::Option(_)) => "option".to_string(),
            Some(Desc::Unit) => "unit".to_string(),
            _ => "value".to_string(),
        };
        // A type's name is an identifier, which the lexer keeps to ASCII
        // letters, digits and `_`, so it is a symbol as it stands.
        let stem = format!("$derive${}${base}", op.tag());
        let hash = short_hash(shape);
        let mut out = format!("{stem}${hash}");
        if self.taken.get(&out).is_some_and(|s| s != shape) {
            out = format!("{stem}${hash}${desc}");
        }
        self.taken.insert(out.clone(), shape.to_string());
        out
    }

    /// Builds every queued body, including the ones building a body queues.
    fn drain(&mut self) {
        loop {
            let (built, idx) = if let Some((op, desc, idx)) = self.queue.pop() {
                (self.body(op, desc), idx)
            } else if let Some((op, desc, idx)) = self.work.pop() {
                (self.worker_body(op, desc), idx)
            } else {
                return;
            };
            let Some((frame, expr)) = built else { continue };
            if crate::profile::enabled() {
                crate::profile::work(crate::profile::Work::DeriveNodesBuilt, nodes(&expr));
            }
            let slot = self.funcs.get_mut(idx);
            slot.params = frame.params;
            slot.locals = frame.locals;
            slot.kind = FuncKind::Body(expr);
        }
    }

    // -- the shape key ------------------------------------------------------

    /// The key two descriptors have to agree on to share a generated function.
    ///
    /// Structural, with a back-reference for a cycle, so a recursive type has a
    /// finite key. Names are in the key only for the operations that print
    /// them.
    ///
    /// A component outside the descriptor's own cycle is in the key as its
    /// own key's hash, kept once ([`Generator::component_key`]), so a type
    /// that reaches another along many paths has a key as long as its own
    /// fields.
    fn shape_key(&mut self, op: Op, desc: usize) -> String {
        let mut out = String::from(op.tag());
        out.push(':');
        let mut path: Vec<usize> = Vec::new();
        self.key_into(op, desc, &mut path, &mut out);
        out
    }

    /// A key that stands for `desc`'s within another's: its key's hash, and
    /// where its key stands among the keys with that hash.
    fn component_key(&mut self, op: Op, desc: usize) -> String {
        let named = op.reads_names();
        if let Some(k) = self.component_keys.get(&(named, desc)) {
            return k.clone();
        }
        let mut key = String::new();
        self.key_into(op, desc, &mut Vec::new(), &mut key);
        let hash = crate::hash::fnv1a(crate::hash::FNV1A, key.as_bytes());
        let keys = self.keys_hashed.entry(hash).or_default();
        let at = keys
            .iter()
            .position(|other| *other == key)
            .unwrap_or_else(|| {
                let at = keys.len();
                keys.push(key);
                at
            });
        let k = format!("#{hash:x}${at}");
        self.component_keys.insert((named, desc), k.clone());
        k
    }

    fn key_into(&mut self, op: Op, desc: usize, path: &mut Vec<usize>, out: &mut String) {
        if let Some(pos) = path.iter().position(|d| *d == desc) {
            out.push_str(&format!("^{}", path.len().saturating_sub(pos)));
            return;
        }
        if let Some(&outer) = path.last() {
            let descs = std::rc::Rc::clone(&self.descs);
            let cycles = &mut self.cycles;
            if cycles.component(&descs, desc) != cycles.component(&descs, outer) {
                let k = self.component_key(op, desc);
                out.push_str(&k);
                return;
            }
        }
        if crate::profile::enabled() {
            crate::profile::work(crate::profile::Work::DerivedTypesKeyed, 1);
        }
        path.push(desc);
        let named = op.reads_names();
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc) {
            Some(Desc::Prim(p)) => out.push_str(&format!("p{}", p.name())),
            // Compared and hashed as its word, so only the operations that
            // print names tell two of these apart.
            Some(Desc::Flags {
                name,
                record,
                fields,
                prim,
            }) => {
                out.push_str(&format!("f{}(", prim.name()));
                if named {
                    out.push_str(name);
                    out.push_str(if *record { "{" } else { "(" });
                    for f in fields {
                        out.push_str(&f.name);
                        out.push(',');
                    }
                }
                out.push(')');
            }
            Some(Desc::Unit) => out.push('u'),
            Some(Desc::Struct {
                name,
                record,
                fields,
            }) => {
                out.push_str("s(");
                if named {
                    out.push_str(name);
                    out.push_str(if *record { "{" } else { "(" });
                }
                for f in fields {
                    if f.ghost {
                        continue;
                    }
                    if named {
                        out.push_str(&f.name);
                        out.push(':');
                    }
                    self.key_into(op, f.ty, path, out);
                    out.push(',');
                }
                out.push(')');
            }
            Some(Desc::Enum { name, variants }) => {
                out.push_str("e(");
                if named {
                    out.push_str(name);
                }
                for v in variants {
                    out.push('|');
                    if named {
                        out.push_str(&v.name);
                        out.push_str(if v.record { "{" } else { "(" });
                    }
                    for f in &v.fields {
                        if named {
                            out.push_str(&f.name);
                            out.push(':');
                        }
                        self.key_into(op, f.ty, path, out);
                        out.push(',');
                    }
                }
                out.push(')');
            }
            Some(Desc::Array(e)) => {
                out.push_str("a(");
                self.key_into(op, *e, path, out);
                out.push(')');
            }
            Some(Desc::Members { list, .. }) => {
                out.push_str("m(");
                self.key_into(op, *list, path, out);
                out.push(')');
            }
            Some(Desc::Option(e)) => {
                out.push_str("o(");
                self.key_into(op, *e, path, out);
                out.push(')');
            }
            Some(Desc::Tuple(es)) => {
                out.push_str("t(");
                for e in es {
                    self.key_into(op, *e, path, out);
                    out.push(',');
                }
                out.push(')');
            }
            _ => out.push('?'),
        }
        path.pop();
    }

    // -- small builders -----------------------------------------------------

    fn ty_of(&self, desc: usize) -> Ty {
        self.env.ty(desc).cloned().unwrap_or(Ty::ERROR)
    }

    fn result_ty(&self, op: Op) -> Ty {
        self.env.result(op).cloned().unwrap_or(Ty::ERROR)
    }

    fn str_ty(&self) -> Ty {
        self.prim_ty(Prim::Str)
    }

    /// `Bool`, which a generated `compare` needs for its `if` even in a
    /// program that derives no `Equal`.
    ///
    /// It read `result(Op::Eq)` alone, which is the type of a `structuralEq`
    /// **call site** — so a program that derives `Ordered` and never asks for `==`
    /// had no `Bool` at all, and every `if (a < b)` in a generated `compare`
    /// was built with a condition of type `Ty::Error`. The verifier caught it
    /// as "branches on a value that is not a Bool" rather than as a missing
    /// type (buri-lang/buri#27). `prim_of[Bool]` is the same type, read off a
    /// `Bool` literal where the program wrote one and off `Program::shapes`
    /// where it did not — and the shape table is every *declared* type, so it
    /// answers whatever the program happens to contain.
    fn bool_ty(&self) -> Ty {
        self.env
            .result(Op::Eq)
            .copied()
            .unwrap_or(self.prim_ty(Prim::Bool))
    }

    /// The word a `Flags` descriptor's value is stored in.
    fn word(&self, desc: usize, prim: Prim, fields: usize) -> flags::Word {
        flags::Word {
            prim,
            fields,
            ty: self.ty_of(desc),
            bool_ty: self.bool_ty(),
            span: Span::NONE,
        }
    }

    fn local_expr(&self, id: LocalId, ty: &Ty) -> Expr {
        Expr::new(ExprKind::Local(id), *ty, Span::NONE)
    }

    fn str_lit(&self, s: &str) -> Expr {
        Expr::new(ExprKind::Str(Name::new(s)), self.str_ty(), Span::NONE)
    }

    fn call(&self, f: FuncIdx, args: Vec<Expr>, ret: Ty) -> Expr {
        Expr::new(ExprKind::CallFunc { func: f, args }, ret, Span::NONE)
    }

    fn intrinsic(&self, name: &str, targs: Vec<Ty>, args: Vec<Expr>, ret: Ty) -> Expr {
        Expr::new(
            ExprKind::Intrinsic {
                name: name.into(),
                targs: targs.into(),
                args,
            },
            ret,
            Span::NONE,
        )
    }

    /// An `IndexSet`'s members, through its `toList`, whose context is `()`.
    fn members_of(&self, to: FuncIdx, list: usize, set: Expr) -> Expr {
        let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        self.call(to, vec![set, unit], self.ty_of(list))
    }

    /// A code pointer to a generated function, for the array helpers.
    fn fn_ref(&self, f: FuncIdx, params: Vec<Ty>, ret: Ty) -> Expr {
        Expr::new(ExprKind::FuncRef(f), Ty::func(params, ret), Span::NONE)
    }

    /// `x.i`, by index — a struct field or a tuple element, whichever the
    /// descriptor says.
    fn project(&self, base: Expr, index: FieldId, tuple: bool, ty: Ty) -> Expr {
        let kind = if tuple {
            ExprKind::TupleIndex {
                base: Box::new(base),
                index,
            }
        } else {
            ExprKind::Field {
                base: Box::new(base),
                index,
            }
        };
        Expr::new(kind, ty, Span::NONE)
    }

    fn variant_pattern(
        &self,
        ty: &Ty,
        variant: VariantId,
        binds: &[(FieldId, LocalId, Ty)],
    ) -> Option<Pattern> {
        let con = ty.head()?;
        let fields = binds
            .iter()
            .map(|(i, l, t)| FieldPat {
                index: *i,
                pattern: Pattern {
                    kind: PatKind::Bind {
                        local: *l,
                        sub: None,
                    },
                    ty: *t,
                    span: Span::NONE,
                },
            })
            .collect();
        Some(Pattern {
            kind: PatKind::Variant {
                con,
                variant,
                fields,
            },
            ty: *ty,
            span: Span::NONE,
        })
    }

    fn wild(&self, ty: &Ty) -> Pattern {
        Pattern {
            kind: PatKind::Wild,
            ty: *ty,
            span: Span::NONE,
        }
    }

    fn arm(&self, pattern: Pattern, body: Expr) -> Arm {
        Arm {
            pattern,
            guard: None,
            body,
            span: Span::NONE,
        }
    }

    fn match_(&self, scrutinee: Expr, arms: Vec<Arm>, ty: Ty) -> Expr {
        Expr::new(
            ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            ty,
            Span::NONE,
        )
    }

    fn enum_lit(&self, ty: &Ty, variant: VariantId, args: Vec<Expr>) -> Option<Expr> {
        let con: TyConId = ty.head()?;
        let targs = match ty.kind() {
            TyKind::Con(_, a) => a.to_vec(),
            _ => Vec::new(),
        };
        Some(Expr::new(
            ExprKind::EnumLit {
                con,
                targs,
                variant,
                args,
            },
            *ty,
            Span::NONE,
        ))
    }

    // -- the bodies ---------------------------------------------------------

    /// The parameters every generated function of one operation takes, and its
    /// body.
    fn body(&mut self, op: Op, desc: usize) -> Option<(Frame, Expr)> {
        let ty = self.ty_of(desc);
        let mut frame = Frame::new();
        let expr = match op {
            Op::Eq | Op::Compare => {
                let a = frame.param("a", &ty);
                let b = frame.param("b", &ty);
                let (ae, be) = (self.local_expr(a, &ty), self.local_expr(b, &ty));
                if op == Op::Eq {
                    self.eq(desc, ae, be, &mut frame)?
                } else {
                    self.compare(desc, ae, be, &mut frame)?
                }
            }
            Op::Show => {
                let x = frame.param("x", &ty);
                let xe = self.local_expr(x, &ty);
                if self.recursive(desc) {
                    let f = self.worker(Op::Show, desc)?;
                    let (empty, str_ty) = (self.str_lit(""), self.str_ty());
                    let none = self.closers();
                    self.call(f, vec![empty, xe, none], str_ty)
                } else {
                    self.show(desc, None, xe, &mut frame)?
                }
            }
            Op::ToJson => {
                let x = frame.param("x", &ty);
                let xe = self.local_expr(x, &ty);
                if self.recursive(desc) {
                    let f = self.worker(Op::ToJson, desc)?;
                    let none = self.no_frames();
                    let json = self.result_ty(Op::ToJson);
                    self.call(f, vec![xe, none], json)
                } else {
                    self.json_of(desc, xe, &mut frame, None)?
                }
            }
            Op::Hash => {
                let acc = self.result_ty(Op::Hash);
                let h = frame.param("h", &acc);
                let x = frame.param("x", &ty);
                let (he, xe) = (self.local_expr(h, &acc), self.local_expr(x, &ty));
                self.hash(desc, he, xe, &mut frame)?
            }
            Op::FromJson => {
                let json = self.env.decoding?.json;
                let j = frame.param("j", &json);
                let path = self.path_ty();
                let parent = frame.param("p", &path);
                let suffix = frame.param("s", &self.str_ty());
                let at = self.path_of(
                    self.local_expr(parent, &path),
                    self.local_expr(suffix, &self.str_ty()),
                )?;
                // A primitive writes its path out only to fail, so it is
                // built there; anything else builds it once, here.
                if let Some(Desc::Prim(prim)) = self.desc(desc) {
                    let je = self.local_expr(j, &json);
                    let body = self.decode_prim(*prim, &ty, je, at, &mut frame)?;
                    return Some((frame, body));
                }
                let p = frame.local("p", &path);
                let body = match self.decode_worker(desc) {
                    Some(down) => {
                        let ret = self.decoded(&ty)?;
                        let args = vec![
                            self.local_expr(j, &json),
                            self.local_expr(p, &path),
                            self.no_levels(),
                        ];
                        self.call(down, args, ret)
                    }
                    None => self.decode(desc, j, p, &mut frame, None)?,
                };
                self.block(vec![self.let_(p, path, at)], body)
            }
        };
        Some((frame, expr))
    }

    /// A worker's parameters and its body ([`Generator::worker`]). A `show`
    /// worker takes the string it appends to, the value and the closing text
    /// it owes, and a `toJson` worker the value and the `Json` values left
    /// open around it.
    fn worker_body(&mut self, op: Op, desc: usize) -> Option<(Frame, Expr)> {
        let (ty, str_ty) = (self.ty_of(desc), self.str_ty());
        if op == Op::ToJson {
            let mut frame = Frame::new();
            let x = frame.param("x", &ty);
            let open = frame.param("open", &self.frames_ty());
            let (x, open) = (
                self.local_expr(x, &ty),
                self.local_expr(open, &self.frames_ty()),
            );
            let expr = self.json_of(desc, x, &mut frame, Some(open))?;
            return Some((frame, expr));
        }
        let strs = Ty::array(str_ty);
        let mut frame = Frame::new();
        let acc = frame.param("acc", &str_ty);
        let x = frame.param("x", &ty);
        let close = frame.param("close", &strs);
        let sink = Sink {
            acc: self.local_expr(acc, &str_ty),
            close: self.local_expr(close, &strs),
        };
        let x = self.local_expr(x, &ty);
        let expr = self.show(desc, Some(sink), x, &mut frame)?;
        Some((frame, expr))
    }

    /// Whether an expression may be written twice without changing what the
    /// program does or what it costs. A projection of a local is; a call is
    /// not.
    fn duplicable(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Local(_)
            | ExprKind::Int(..)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit => true,
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                Generator::duplicable(base)
            }
            _ => false,
        }
    }

    /// The operation at one descriptor, either inlined or as a call to the
    /// generated function for it.
    fn eq(&mut self, desc: usize, a: Expr, b: Expr, frame: &mut Frame) -> Option<Expr> {
        let bool_ty = self.bool_ty();
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            Desc::Prim(p) => Some(Expr::new(
                ExprKind::Prim {
                    op: PrimOp::Eq,
                    prim: *p,
                    args: Box::new([a, b]),
                },
                bool_ty,
                Span::NONE,
            )),
            Desc::Flags { prim, .. } => Some(self.prim_test(PrimOp::Eq, *prim, a, b)),
            Desc::Unit => Some(Expr::new(ExprKind::Bool(true), bool_ty, Span::NONE)),
            Desc::Struct { fields, .. } => {
                let parts: Vec<(FieldId, usize)> = fields
                    .entries()
                    .filter(|(_, f)| !f.ghost)
                    .map(|(i, f)| (i, f.ty))
                    .collect();
                self.eq_fields(&parts, a, b, false, frame)
            }
            Desc::Tuple(es) => {
                let parts: Vec<(FieldId, usize)> = es.entries().map(|(i, d)| (i, *d)).collect();
                self.eq_fields(&parts, a, b, true, frame)
            }
            Desc::Array(elem) => {
                let elem_ty = self.ty_of(*elem);
                let f = self.request(Op::Eq, *elem)?;
                let ptr = self.fn_ref(f, vec![elem_ty, elem_ty], bool_ty);
                Some(self.intrinsic("deriveArrayEq", vec![elem_ty], vec![a, b, ptr], bool_ty))
            }
            Desc::Option(inner) => self.eq_option(desc, *inner, a, b, frame),
            Desc::Enum { variants, .. } => self.eq_enum(desc, variants, a, b, frame),
            // An `IndexSet` compares and hashes through the `Equal` and `Hash` it
            // writes by hand, and has no `Ordered`.
            Desc::Members { .. } | Desc::Opaque(_) => None,
        }
    }

    /// `a.0 == b.0 && a.1 == b.1`, right-nested so the first difference stops
    /// the walk.
    fn eq_fields(
        &mut self,
        fields: &[(FieldId, usize)],
        a: Expr,
        b: Expr,
        tuple: bool,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let bool_ty = self.bool_ty();
        let mut acc: Option<Expr> = None;
        for (i, d) in fields.iter().rev() {
            let fty = self.ty_of(*d);
            let ae = self.project(a.clone(), *i, tuple, fty);
            let be = self.project(b.clone(), *i, tuple, fty);
            let one = self.walk_at(Op::Eq, *d, vec![ae, be], frame)?;
            acc = Some(self.then_eq(one, acc));
        }
        Some(acc.unwrap_or_else(|| Expr::new(ExprKind::Bool(true), bool_ty, Span::NONE)))
    }

    fn eq_option(
        &mut self,
        desc: usize,
        inner: usize,
        a: Expr,
        b: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let ty = self.ty_of(desc);
        let inner_ty = self.ty_of(inner);
        let bool_ty = self.bool_ty();
        let (x, y) = (frame.local("x", &inner_ty), frame.local("y", &inner_ty));
        let some_x = self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, x, inner_ty)])?;
        let some_y = self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, y, inner_ty)])?;
        let none = self.variant_pattern(&ty, OPTION_NONE, &[])?;
        let inner_eq = self.at(
            Op::Eq,
            inner,
            vec![self.local_expr(x, &inner_ty), self.local_expr(y, &inner_ty)],
        )?;
        let false_ = Expr::new(ExprKind::Bool(false), bool_ty, Span::NONE);
        let true_ = Expr::new(ExprKind::Bool(true), bool_ty, Span::NONE);
        let some_arm = self.match_(
            b.clone(),
            vec![
                self.arm(some_y, inner_eq),
                self.arm(self.wild(&ty), false_.clone()),
            ],
            bool_ty,
        );
        let none_arm = self.match_(
            b,
            vec![self.arm(none, true_), self.arm(self.wild(&ty), false_)],
            bool_ty,
        );
        Some(self.match_(
            a,
            vec![
                self.arm(some_x, some_arm),
                self.arm(self.wild(&ty), none_arm),
            ],
            bool_ty,
        ))
    }

    fn eq_enum(
        &mut self,
        desc: usize,
        variants: &Dense<VariantId, DescVariant>,
        a: Expr,
        b: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let ty = self.ty_of(desc);
        let bool_ty = self.bool_ty();
        let mut arms: Vec<Arm> = Vec::new();
        let false_ = Expr::new(ExprKind::Bool(false), bool_ty, Span::NONE);
        for (vi, v) in variants.entries() {
            let payload = self.payload(&ty, vi, v, &[a.clone(), b.clone()], frame)?;
            let mut acc: Option<Expr> = None;
            for run in payload.runs().into_iter().rev() {
                let descs = payload.fields.get(run.clone())?.to_vec();
                acc =
                    Some(
                        self.read(&payload, run, frame, false_.clone(), |g, frame, values| {
                            let mut acc = acc;
                            for ((_, d, _), xs) in descs.iter().zip(values).rev() {
                                let one = g.walk_at(Op::Eq, *d, xs, frame)?;
                                acc = Some(g.then_eq(one, acc));
                            }
                            acc
                        })?,
                    );
            }
            let same = acc.unwrap_or_else(|| Expr::new(ExprKind::Bool(true), bool_ty, Span::NONE));
            let mut patterns = payload.patterns.into_iter();
            let (px, py) = (patterns.next()?, patterns.next()?);
            let inner = self.match_(
                b.clone(),
                vec![self.arm(py, same), self.arm(self.wild(&ty), false_.clone())],
                bool_ty,
            );
            arms.push(self.arm(px, inner));
        }
        Some(self.match_(a, arms, bool_ty))
    }

    // -- ordering -----------------------------------------------------------

    fn order_lit(&self, which: VariantId) -> Option<Expr> {
        let ty = self.result_ty(Op::Compare);
        self.enum_lit(&ty, which, Vec::new())
    }

    /// `a < b` as `Less`, `a > b` as `Greater`, and `otherwise` for the rest.
    fn compare_prim(&self, p: Prim, a: Expr, b: Expr, otherwise: Expr) -> Option<Expr> {
        let order = self.result_ty(Op::Compare);
        let gt = self.prim_test(PrimOp::Gt, p, a.clone(), b.clone());
        let inner = self.choose(gt, self.order_lit(ORDER_GREATER)?, otherwise, order);
        let lt = self.prim_test(PrimOp::Lt, p, a, b);
        Some(self.choose(lt, self.order_lit(ORDER_LESS)?, inner, order))
    }

    /// A float's `compare`: `-inf < … < -0.0 == 0.0 < … < inf < NaN`, every
    /// NaN equal to every other. `==` at a float is SPEC 7.2's, where every NaN
    /// equals every other and the two zeros are equal, so `x == y` settles
    /// both, and `x == NaN` is how a lone NaN is found. `stencil/emit.rs`'s
    /// `compare_float` is the same steps.
    fn compare_float(&self, desc: usize, p: Prim, a: Expr, b: Expr) -> Option<Expr> {
        let order = self.result_ty(Op::Compare);
        let nan = Expr::new(ExprKind::Float(f64::NAN), self.ty_of(desc), Span::NONE);
        let one_nan = self.choose(
            self.prim_test(PrimOp::Eq, p, a.clone(), nan),
            self.order_lit(ORDER_GREATER)?,
            self.order_lit(ORDER_LESS)?,
            order,
        );
        let same = self.prim_test(PrimOp::Eq, p, a.clone(), b.clone());
        let rest = self.choose(same, self.order_lit(ORDER_EQUAL)?, one_nan, order);
        self.compare_prim(p, a, b, rest)
    }

    fn prim_test(&self, op: PrimOp, p: Prim, a: Expr, b: Expr) -> Expr {
        Expr::new(
            ExprKind::Prim {
                op,
                prim: p,
                args: Box::new([a, b]),
            },
            self.bool_ty(),
            Span::NONE,
        )
    }

    fn choose(&self, cond: Expr, then: Expr, else_: Expr, ty: Ty) -> Expr {
        Expr::new(
            ExprKind::If {
                cond: Box::new(cond),
                then: Box::new(then),
                else_: Box::new(else_),
            },
            ty,
            Span::NONE,
        )
    }

    fn compare(&mut self, desc: usize, a: Expr, b: Expr, frame: &mut Frame) -> Option<Expr> {
        let order = self.result_ty(Op::Compare);
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            Desc::Prim(p) if p.is_float() => self.compare_float(desc, *p, a, b),
            // One pass over the bytes answers both of `compare_prim`'s questions.
            Desc::Prim(Prim::Str) => {
                Some(self.intrinsic("str.compare", Vec::new(), vec![a, b], order))
            }
            Desc::Prim(p) | Desc::Flags { prim: p, .. } => {
                let otherwise = self.order_lit(ORDER_EQUAL)?;
                self.compare_prim(*p, a, b, otherwise)
            }
            Desc::Unit => self.order_lit(ORDER_EQUAL),
            Desc::Struct { fields, .. } => {
                let parts: Vec<(FieldId, usize)> = fields
                    .entries()
                    .filter(|(_, f)| !f.ghost)
                    .map(|(i, f)| (i, f.ty))
                    .collect();
                self.compare_fields(&parts, a, b, false, frame)
            }
            Desc::Tuple(es) => {
                let parts: Vec<(FieldId, usize)> = es.entries().map(|(i, d)| (i, *d)).collect();
                self.compare_fields(&parts, a, b, true, frame)
            }
            Desc::Array(elem) => {
                let elem_ty = self.ty_of(*elem);
                let f = self.request(Op::Compare, *elem)?;
                let ptr = self.fn_ref(f, vec![elem_ty, elem_ty], order);
                Some(self.intrinsic("deriveArrayCompare", vec![elem_ty], vec![a, b, ptr], order))
            }
            Desc::Option(inner) => self.compare_option(desc, *inner, a, b, frame),
            Desc::Enum { variants, .. } => self.compare_enum(desc, variants, a, b, frame),
            // An `IndexSet` compares and hashes through the `Equal` and `Hash` it
            // writes by hand, and has no `Ordered`.
            Desc::Members { .. } | Desc::Opaque(_) => None,
        }
    }

    /// `match cmp(a.0, b.0) { .Equal => <the rest>, c => c }`, which is the
    /// lexicographic order native layout and `$cmp` both give.
    fn compare_fields(
        &mut self,
        fields: &[(FieldId, usize)],
        a: Expr,
        b: Expr,
        tuple: bool,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let mut acc: Option<Expr> = None;
        for (i, d) in fields.iter().rev() {
            let fty = self.ty_of(*d);
            let ae = self.project(a.clone(), *i, tuple, fty);
            let be = self.project(b.clone(), *i, tuple, fty);
            let one = self.walk_at(Op::Compare, *d, vec![ae, be], frame)?;
            acc = Some(self.then_compare(one, acc, frame)?);
        }
        match acc {
            Some(e) => Some(e),
            None => self.order_lit(ORDER_EQUAL),
        }
    }

    fn compare_option(
        &mut self,
        desc: usize,
        inner: usize,
        a: Expr,
        b: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        // `.None` sorts before every `.Some`, which is what `$cmp` does with
        // the `undefined` it represents `None` as.
        let ty = self.ty_of(desc);
        let inner_ty = self.ty_of(inner);
        let order = self.result_ty(Op::Compare);
        let (x, y) = (frame.local("x", &inner_ty), frame.local("y", &inner_ty));
        let some_x = self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, x, inner_ty)])?;
        let some_y = self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, y, inner_ty)])?;
        let none = self.variant_pattern(&ty, OPTION_NONE, &[])?;
        let inner_cmp = self.at(
            Op::Compare,
            inner,
            vec![self.local_expr(x, &inner_ty), self.local_expr(y, &inner_ty)],
        )?;
        let some_arm = self.match_(
            b.clone(),
            vec![
                self.arm(some_y, inner_cmp),
                self.arm(self.wild(&ty), self.order_lit(ORDER_GREATER)?),
            ],
            order,
        );
        let none_arm = self.match_(
            b,
            vec![
                self.arm(none, self.order_lit(ORDER_EQUAL)?),
                self.arm(self.wild(&ty), self.order_lit(ORDER_LESS)?),
            ],
            order,
        );
        Some(self.match_(
            a,
            vec![
                self.arm(some_x, some_arm),
                self.arm(self.wild(&ty), none_arm),
            ],
            order,
        ))
    }

    /// Tag first, then payload — declaration order is the order, which is what
    /// makes `derive Ordered` on an enum mean what a reader of the declaration
    /// expects.
    ///
    /// Up to [`RANKED_COMPARE_MIN`] variants, each arm for `a` matches `b`
    /// against every variant, which is a direct jump per pair. Past it the
    /// variants are ranked once each and the ranks compared, because `n²` arms
    /// for `n` variants was 90,000 arms at 300.
    fn compare_enum(
        &mut self,
        desc: usize,
        variants: &Dense<VariantId, DescVariant>,
        a: Expr,
        b: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        if variants.len() > RANKED_COMPARE_MIN {
            let int = self.prim_ty(Prim::I64);
            return self.compare_enum_ranked(desc, variants, a, b, int, frame);
        }
        let ty = self.ty_of(desc);
        let order = self.result_ty(Op::Compare);
        let mut arms: Vec<Arm> = Vec::new();
        for (vi, v) in variants.entries() {
            let sides = [a.clone(), b.clone()];
            let (px, py, same) = self.same_variant(&ty, vi, v, &sides, frame)?;
            // A lower-numbered variant on the right means this one is greater.
            let mut inner: Vec<Arm> = Vec::new();
            for wi in variants.ids() {
                if wi == vi {
                    inner.push(self.arm(py.clone(), same.clone()));
                    continue;
                }
                let pat = self.tag_pattern(&ty, wi)?;
                let which = if wi < vi {
                    self.order_lit(ORDER_GREATER)?
                } else {
                    self.order_lit(ORDER_LESS)?
                };
                inner.push(self.arm(pat, which));
            }
            arms.push(self.arm(px, self.match_(b.clone(), inner, order)));
        }
        Some(self.match_(a, arms, order))
    }

    /// The arm patterns for variant `vi` on each of `sides`, and the
    /// lexicographic comparison of the two payloads.
    fn same_variant(
        &mut self,
        ty: &Ty,
        vi: VariantId,
        v: &DescVariant,
        sides: &[Expr],
        frame: &mut Frame,
    ) -> Option<(Pattern, Pattern, Expr)> {
        let payload = self.payload(ty, vi, v, sides, frame)?;
        let equal_lit = self.order_lit(ORDER_EQUAL)?;
        let mut acc: Option<Expr> = None;
        for run in payload.runs().into_iter().rev() {
            let descs = payload.fields.get(run.clone())?.to_vec();
            acc = Some(self.read(
                &payload,
                run,
                frame,
                equal_lit.clone(),
                |g, frame, values| {
                    let mut acc = acc;
                    for ((_, d, _), xs) in descs.iter().zip(values).rev() {
                        let one = g.walk_at(Op::Compare, *d, xs, frame)?;
                        acc = Some(g.then_compare(one, acc, frame)?);
                    }
                    acc
                },
            )?);
        }
        let same = acc.unwrap_or(equal_lit);
        let mut patterns = payload.patterns.into_iter();
        Some((patterns.next()?, patterns.next()?, same))
    }

    /// `compare` for a wide enum, in code linear in its variants:
    ///
    /// ```text
    /// let ra = match a { .V0 => 0, .V1 => 1, … };
    /// let rb = match b { .V0 => 0, .V1 => 1, … };
    /// if ra < rb { .Less } else if ra > rb { .Greater } else {
    ///     match a { .V0(x) => match b { .V0(y) => <payloads>, _ => .Equal }, …, _ => .Equal }
    /// }
    /// ```
    fn compare_enum_ranked(
        &mut self,
        desc: usize,
        variants: &Dense<VariantId, DescVariant>,
        a: Expr,
        b: Expr,
        int: Ty,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let ty = self.ty_of(desc);
        let order = self.result_ty(Op::Compare);
        let bool_ty = self.bool_ty();
        let rank = |this: &Self, x: Expr| -> Option<Expr> {
            let mut arms = Vec::with_capacity(variants.len());
            for vi in variants.ids() {
                let lit = Expr::new(
                    ExprKind::Int(typed::Magnitude::new(vi.index() as u128), false),
                    int,
                    Span::NONE,
                );
                arms.push(this.arm(this.tag_pattern(&ty, vi)?, lit));
            }
            Some(this.match_(x, arms, int))
        };
        let (ra, rb) = (frame.local("ra", &int), frame.local("rb", &int));
        let let_rank = |this: &Self, local: LocalId, x: Expr| -> Option<typed::Stmt> {
            Some(typed::Stmt::Let {
                pattern: Pattern {
                    kind: PatKind::Bind { local, sub: None },
                    ty: int,
                    span: Span::NONE,
                },
                value: rank(this, x)?,
                span: Span::NONE,
            })
        };
        let stmts = vec![
            let_rank(self, ra, a.clone())?,
            let_rank(self, rb, b.clone())?,
        ];

        let mut arms: Vec<Arm> = Vec::new();
        for (vi, v) in variants.entries() {
            if v.fields.is_empty() {
                continue;
            }
            let sides = [a.clone(), b.clone()];
            let (px, py, same) = self.same_variant(&ty, vi, v, &sides, frame)?;
            let inner = self.match_(
                b.clone(),
                vec![
                    self.arm(py, same),
                    self.arm(self.wild(&ty), self.order_lit(ORDER_EQUAL)?),
                ],
                order,
            );
            arms.push(self.arm(px, inner));
        }
        let payloads = if arms.is_empty() {
            self.order_lit(ORDER_EQUAL)?
        } else {
            if arms.len() < variants.len() {
                arms.push(self.arm(self.wild(&ty), self.order_lit(ORDER_EQUAL)?));
            }
            self.match_(a, arms, order)
        };
        let ranks = |op: PrimOp| {
            Expr::new(
                ExprKind::Prim {
                    op,
                    prim: Prim::I64,
                    args: Box::new([self.local_expr(ra, &int), self.local_expr(rb, &int)]),
                },
                bool_ty,
                Span::NONE,
            )
        };
        let greater = Expr::new(
            ExprKind::If {
                cond: Box::new(ranks(PrimOp::Gt)),
                then: Box::new(self.order_lit(ORDER_GREATER)?),
                else_: Box::new(payloads),
            },
            order,
            Span::NONE,
        );
        let body = Expr::new(
            ExprKind::If {
                cond: Box::new(ranks(PrimOp::Lt)),
                then: Box::new(self.order_lit(ORDER_LESS)?),
                else_: Box::new(greater),
            },
            order,
            Span::NONE,
        );
        Some(Expr::new(
            ExprKind::Block {
                stmts,
                tail: Some(Box::new(body)),
            },
            order,
            Span::NONE,
        ))
    }

    /// A variant pattern that binds nothing, for a test that only reads the
    /// tag. Fields are matched with `_`, which is what makes it legal at a
    /// variant that carries a payload.
    fn tag_pattern(&self, ty: &Ty, variant: VariantId) -> Option<Pattern> {
        let con = ty.head()?;
        Some(Pattern {
            kind: PatKind::Variant {
                con,
                variant,
                fields: Vec::new(),
            },
            ty: *ty,
            span: Span::NONE,
        })
    }

    /// The arm patterns for variant `vi` on each of `sides`. Up to
    /// [`EAGER_FIELDS_MAX`] fields they bind the whole payload. Past it they
    /// bind nothing, because every field bound at the arm's entry is a load
    /// there, and 401 of them in one region made `llc` quadratic.
    fn payload(
        &mut self,
        ty: &Ty,
        vi: VariantId,
        v: &DescVariant,
        sides: &[Expr],
        frame: &mut Frame,
    ) -> Option<Payload> {
        let fields: Vec<(FieldId, usize, Ty)> = v
            .fields
            .entries()
            .map(|(id, f)| (id, f.ty, self.ty_of(f.ty)))
            .collect();
        let lazy = fields.len() > EAGER_FIELDS_MAX && sides.iter().all(Generator::duplicable);
        let mut payload = Payload {
            ty: *ty,
            vi,
            sides: sides.to_vec(),
            fields,
            patterns: Vec::new(),
            bound: None,
        };
        if lazy {
            for _ in sides {
                payload.patterns.push(self.tag_pattern(ty, vi)?);
            }
            return Some(payload);
        }
        let (binds, bound) = self.bind(&payload, 0..payload.fields.len(), frame)?;
        for b in &binds {
            payload.patterns.push(self.variant_pattern(ty, vi, b)?);
        }
        payload.bound = Some(bound);
        Some(payload)
    }

    /// A local for each field in `run` on each side: the bindings for each
    /// side's pattern, and each field's value per side.
    fn bind(
        &self,
        payload: &Payload,
        run: std::ops::Range<usize>,
        frame: &mut Frame,
    ) -> Option<(Vec<Binds>, Vec<Vec<Expr>>)> {
        let mut binds: Vec<Binds> = vec![Vec::new(); payload.sides.len()];
        let mut values: Vec<Vec<Expr>> = Vec::new();
        for fi in run {
            let (id, _, fty) = payload.fields.get(fi)?;
            let mut each = Vec::new();
            for (side, b) in binds.iter_mut().enumerate() {
                let l = frame.local(side_name(side), fty);
                b.push((*id, l, *fty));
                each.push(self.local_expr(l, fty));
            }
            values.push(each);
        }
        Some((binds, values))
    }

    /// `use_` over the fields in `run`, each a value per side. Fields the arm
    /// didn't bind are read here, by matching each side again and binding just
    /// these: `match a { .V(x0, x1, ..) => match b { .V(y0, y1, ..) => use_(..),
    /// _ => other }, _ => other }`. Both sides are already known to be that
    /// variant, so `other` never runs.
    fn read(
        &mut self,
        payload: &Payload,
        run: std::ops::Range<usize>,
        frame: &mut Frame,
        other: Expr,
        use_: impl FnOnce(&mut Self, &mut Frame, Vec<Vec<Expr>>) -> Option<Expr>,
    ) -> Option<Expr> {
        if let Some(bound) = &payload.bound {
            return use_(self, frame, bound.get(run)?.to_vec());
        }
        let (binds, values) = self.bind(payload, run, frame)?;
        let mut body = use_(self, frame, values)?;
        for (side, b) in payload.sides.iter().zip(&binds).rev() {
            let pat = self.variant_pattern(&payload.ty, payload.vi, b)?;
            let ty = body.ty;
            body = self.match_(
                side.clone(),
                vec![
                    self.arm(pat, body),
                    self.arm(self.wild(&payload.ty), other.clone()),
                ],
                ty,
            );
        }
        Some(body)
    }

    /// `match one { .Equal => rest, c => c }`, or `one` alone at the end.
    fn then_compare(&self, one: Expr, rest: Option<Expr>, frame: &mut Frame) -> Option<Expr> {
        let Some(rest) = rest else { return Some(one) };
        let order = self.result_ty(Op::Compare);
        let c = frame.local("c", &order);
        let equal = self.variant_pattern(&order, ORDER_EQUAL, &[])?;
        let bind = Pattern {
            kind: PatKind::Bind {
                local: c,
                sub: None,
            },
            ty: order,
            span: Span::NONE,
        };
        Some(self.match_(
            one,
            vec![
                self.arm(equal, rest),
                self.arm(bind, self.local_expr(c, &order)),
            ],
            order,
        ))
    }

    /// `one && rest`, or `one` alone at the end.
    fn then_eq(&self, one: Expr, rest: Option<Expr>) -> Expr {
        match rest {
            None => one,
            Some(rest) => Expr::new(
                ExprKind::And {
                    lhs: Box::new(one),
                    rhs: Box::new(rest),
                },
                self.bool_ty(),
                Span::NONE,
            ),
        }
    }

    // -- rendering ----------------------------------------------------------

    /// `x`'s rendering, or, under a sink, its string with `x`'s rendering and
    /// then its closing text appended.
    ///
    /// A `show` answers a string of its own, and a field's rendering is a
    /// string its parent copies into its own. That is cheap for a type only as
    /// deep as its declaration, but a value of a type that can hold itself is
    /// as deep as its data, and copying at every level made showing a list
    /// 100,000 deep copy about five billion bytes. So such a type's `show` is
    /// `worker("", x)` ([`Generator::worker`]), and the worker renders under
    /// `acc`: it appends its text to the string it is handed and hands that
    /// string to the worker of each field that can be deep, so each byte is
    /// written once. `str.concat` takes the string, which is unique, and grows
    /// it in place, doubling when it is full. A field that can't be deep is
    /// rendered by its own `show` and appended.
    ///
    /// Text after a deep field is owed rather than written, so that the field
    /// is the worker's last act: a call in tail position, which
    /// `middle::tail_calls` makes a loop. The sink's `close` lists what is
    /// owed, and [`Generator::flush`] writes it where a value ends with no
    /// deep field. An `Option`, a tuple or a list on the way is written out
    /// in place ([`Generator::into`]), so the call is to the worker itself.
    fn show(&mut self, desc: usize, acc: Option<Sink>, x: Expr, frame: &mut Frame) -> Option<Expr> {
        let str_ty = self.str_ty();
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            Desc::Prim(_) => {
                let ty = self.ty_of(desc);
                Some(self.intrinsic("derivePrimShow", vec![ty], vec![x], str_ty))
            }
            Desc::Unit => Some(self.str_lit("()")),
            Desc::Flags {
                name,
                record,
                fields,
                prim,
            } => {
                let word = self.word(desc, *prim, fields.len());
                let open = if *record {
                    format!("{name} {{ ")
                } else {
                    format!("{name}(")
                };
                let mut parts: Vec<Part> = vec![Part::Text(open)];
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        parts.push(Part::Text(", ".into()));
                    }
                    if *record {
                        parts.push(Part::Text(format!("{}: ", f.name)));
                    }
                    let bit = word.bit(x.clone(), i);
                    let shown =
                        self.intrinsic("derivePrimShow", vec![word.bool_ty], vec![bit], str_ty);
                    parts.push(Part::Str(shown));
                }
                parts.push(Part::Text(if *record { " }" } else { ")" }.to_string()));
                Some(self.joined(parts))
            }
            Desc::Struct {
                name,
                record,
                fields,
            } => {
                // A struct with no fields is still written with its delimiters:
                // `Hollow {}` is a value and `Hollow` is a type. `$show` renders
                // the same shape, because a failure report and a hand-called
                // `show` may not disagree about one value.
                let parts: Vec<(String, FieldId, usize)> = fields
                    .entries()
                    .filter(|(_, f)| !f.ghost)
                    .map(|(i, f)| (f.name.clone(), i, f.ty))
                    .collect();
                if parts.is_empty() {
                    let shown = if *record {
                        format!("{name} {{}}")
                    } else {
                        format!("{name}()")
                    };
                    return Some(self.str_lit(&shown));
                }
                self.show_fields(name, *record, &parts, acc, x, false, frame)
            }
            Desc::Tuple(es) => {
                let parts: Vec<(String, FieldId, usize)> =
                    es.entries().map(|(i, d)| (String::new(), i, *d)).collect();
                self.show_fields("", false, &parts, acc, x, true, frame)
            }
            Desc::Array(elem) => {
                let elem_ty = self.ty_of(*elem);
                let Some(sink) = acc else {
                    let f = self.request(Op::Show, *elem)?;
                    let ptr = self.fn_ref(f, vec![elem_ty], str_ty);
                    return Some(self.intrinsic(
                        "deriveArrayShow",
                        vec![elem_ty],
                        vec![x, ptr],
                        str_ty,
                    ));
                };
                self.into(sink, desc, x, frame)
            }
            Desc::Option(inner) => {
                if let Some(sink) = acc {
                    return self.into(sink, desc, x, frame);
                }
                let ty = self.ty_of(desc);
                let inner_ty = self.ty_of(*inner);
                let v = frame.local("v", &inner_ty);
                let some =
                    self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, v, inner_ty)])?;
                let value = self.local_expr(v, &inner_ty);
                let shown = self.part(false, *inner, value)?;
                let parts = vec![Part::Text(".Some(".into()), shown, Part::Text(")".into())];
                let body = self.rendered(None, parts, frame)?;
                let none = self.rendered(None, vec![Part::Text(".None".into())], frame)?;
                Some(self.match_(
                    x,
                    vec![self.arm(some, body), self.arm(self.wild(&ty), none)],
                    str_ty,
                ))
            }
            Desc::Enum { variants, .. } => {
                let ty = self.ty_of(desc);
                let mut arms: Vec<Arm> = Vec::new();
                for (vi, v) in variants.entries() {
                    let mut binds: Binds = Vec::new();
                    for (fi, f) in v.fields.entries() {
                        let fty = self.ty_of(f.ty);
                        binds.push((fi, frame.local("v", &fty), fty));
                    }
                    let pat = self.variant_pattern(&ty, vi, &binds)?;
                    let mut parts: Vec<Part> = Vec::new();
                    if v.fields.is_empty() {
                        parts.push(Part::Text(format!(".{}", v.name)));
                    } else {
                        let open = if v.record {
                            format!(".{} {{ ", v.name)
                        } else {
                            format!(".{}(", v.name)
                        };
                        parts.push(Part::Text(open));
                        for (k, f) in v.fields.iter().enumerate() {
                            if k > 0 {
                                parts.push(Part::Text(", ".into()));
                            }
                            if v.record {
                                parts.push(Part::Text(format!("{}: ", f.name)));
                            }
                            let (_, l, lt) = binds.get(k)?;
                            let value = self.local_expr(*l, lt);
                            parts.push(self.part(acc.is_some(), f.ty, value)?);
                        }
                        parts.push(Part::Text(if v.record {
                            " }".to_string()
                        } else {
                            ")".to_string()
                        }));
                    }
                    let body = self.rendered(acc.clone(), parts, frame)?;
                    arms.push(self.arm(pat, body));
                }
                Some(self.match_(x, arms, str_ty))
            }
            Desc::Members { list, to, .. } => {
                let xs = self.members_of(*to, *list, x);
                match acc {
                    None => self.at(Op::Show, *list, vec![xs]),
                    Some(sink) => {
                        let f = self.worker(Op::Show, *list)?;
                        Some(self.call(f, vec![sink.acc, xs, sink.close], str_ty))
                    }
                }
            }
            Desc::Opaque(_) => None,
        }
    }

    /// Whether a value of the described type can hold another of its own
    /// type, and so be as deep as its data rather than its declaration.
    fn recursive(&mut self, desc: usize) -> bool {
        let descs = std::rc::Rc::clone(&self.descs);
        self.cycles.recursive(&descs, desc)
    }

    /// The worker that appends a value of the described type to the string it
    /// is handed ([`Generator::show`]), or converts one with `Json` values
    /// left open around it ([`Generator::json_into`]), minted on first use.
    /// It is shared by every descriptor its operation's function is, and
    /// named after it.
    fn worker(&mut self, op: Op, desc: usize) -> Option<FuncIdx> {
        let show = self.request(op, desc)?;
        if let Some(f) = self.workers.get(&show) {
            return Some(*f);
        }
        let ret = self.result_ty(op);
        let shown = self.funcs.get(show);
        let (symbol, debug_name) = (
            format!("{}$into", shown.symbol),
            format!("{}$into", shown.debug_name),
        );
        // Reserved before the body is built, so that a type that holds
        // itself finds its own worker rather than minting another.
        let idx = self.funcs.push(Func {
            symbol,
            debug_name,
            params: Vec::new(),
            locals: typed::Locals::new(),
            kind: FuncKind::Unbuilt,
            ret,
            desc: None,
            env: false,
            span: Span::NONE,
        });
        self.workers.insert(show, idx);
        self.work.push((op, desc, idx));
        Some(idx)
    }

    /// The part that renders a field's `value`: under a worker, a field that
    /// can be deep is appended by its own worker, and any other is a string
    /// its `show` renders.
    fn part(&mut self, into: bool, desc: usize, value: Expr) -> Option<Part> {
        if into && self.recursive(desc) {
            return Some(Part::Into(desc, value));
        }
        Some(Part::Str(self.at(Op::Show, desc, vec![value])?))
    }

    /// `parts` rendered: joined into a string of their own, or, under a sink,
    /// appended to its string in order, then its closing text. The last part
    /// a worker appends is appended last, with what follows it owed.
    fn rendered(
        &mut self,
        sink: Option<Sink>,
        parts: Vec<Part>,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let Some(Sink { acc, close }) = sink else {
            return Some(self.one_string(parts));
        };
        // The parts before the last deep one, that one, and the rest.
        let (mut head, mut last, mut after) = (Vec::new(), None, Vec::new());
        for p in merge(parts) {
            match p {
                Part::Into(d, value) => {
                    if let Some((d, value)) = last.replace((d, value)) {
                        head.push(Part::Into(d, value));
                    }
                    head.append(&mut after);
                }
                p => after.push(p),
            }
        }
        let acc = self.appended(acc, head)?;
        let Some((d, value)) = last else {
            let acc = self.append(acc, after);
            return self.flush(acc, close);
        };
        let owed = self.one_string(after);
        let close = self.pushed(close, owed);
        self.into(Sink { acc, close }, d, value, frame)
    }

    /// `acc` with `parts` appended, each deep one by its worker, which owes
    /// nothing.
    fn appended(&mut self, mut acc: Expr, parts: Vec<Part>) -> Option<Expr> {
        let str_ty = self.str_ty();
        let mut run: Vec<Part> = Vec::new();
        for p in parts {
            match p {
                Part::Into(d, value) => {
                    acc = self.append(acc, std::mem::take(&mut run));
                    let f = self.worker(Op::Show, d)?;
                    let none = self.closers();
                    acc = self.call(f, vec![acc, value, none], str_ty);
                }
                p => run.push(p),
            }
        }
        if run.is_empty() {
            return Some(acc);
        }
        Some(self.append(acc, run))
    }

    /// A value of the described type, which can be deep, appended to the
    /// sink's string, then the sink's closing text. An `Option`, a tuple or a
    /// list is written out in place, so that the value it holds is appended
    /// in tail position too, and anything else is its worker's tail call.
    fn into(&mut self, sink: Sink, desc: usize, x: Expr, frame: &mut Frame) -> Option<Expr> {
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            Desc::Option(inner) => {
                let (named, sink) = self.named(sink, frame);
                let ty = self.ty_of(desc);
                let inner_ty = self.ty_of(*inner);
                let v = frame.local("v", &inner_ty);
                let some =
                    self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, v, inner_ty)])?;
                let value = self.local_expr(v, &inner_ty);
                let shown = self.part(true, *inner, value)?;
                let parts = vec![Part::Text(".Some(".into()), shown, Part::Text(")".into())];
                let body = self.rendered(Some(sink.clone()), parts, frame)?;
                let none = vec![Part::Text(".None".into())];
                let none = self.rendered(Some(sink), none, frame)?;
                let arms = vec![self.arm(some, body), self.arm(self.wild(&ty), none)];
                Some(self.block(named, self.match_(x, arms, self.str_ty())))
            }
            Desc::Tuple(es) => {
                let parts: Vec<(String, FieldId, usize)> =
                    es.entries().map(|(i, d)| (String::new(), i, *d)).collect();
                self.show_fields("", false, &parts, Some(sink), x, true, frame)
            }
            Desc::Array(elem) => self.list_into(sink, *elem, x, frame),
            _ => {
                let f = self.worker(Op::Show, desc)?;
                Some(self.call(f, vec![sink.acc, x, sink.close], self.str_ty()))
            }
        }
    }

    /// [`Generator::into`] for a list: `[` and every element but the last,
    /// each followed by `, `, through [`Generator::list_init`]'s loop, then
    /// the last element in tail position, and `]` owed after it.
    fn list_into(&mut self, sink: Sink, elem: usize, xs: Expr, frame: &mut Frame) -> Option<Expr> {
        let (str_ty, int) = (self.str_ty(), self.prim_ty(Prim::I64));
        let open = self.str_lit("[");
        let f = self.concat();
        let opened = self.call(f, vec![sink.acc, open], str_ty);
        let length = self.rt("list.length", vec![xs.clone()], int);
        let last = frame.local("last", &int);
        let last_e = self.local_expr(last, &int);
        let init = self.list_init(Op::Show, elem)?;
        let walked = self.call(
            init,
            vec![opened, xs.clone(), self.int_lit(0), last_e.clone()],
            str_ty,
        );
        let mut named = vec![self.let_(last, int, self.minus_one(length))];
        let (more, sink) = self.named(
            Sink {
                acc: walked,
                close: sink.close,
            },
            frame,
        );
        named.extend(more);
        let x = frame.local("x", &self.ty_of(elem));
        let value = self.local_expr(x, &self.ty_of(elem));
        let shown = self.part(true, elem, value)?;
        let parts = vec![shown, Part::Text("]".into())];
        let then = self.rendered(Some(sink.clone()), parts, frame)?;
        let empty = self.rendered(Some(sink), vec![Part::Text("]".into())], frame)?;
        let body = self.on_index(xs, last_e, x, elem, then, empty)?;
        Some(self.block(named, body))
    }

    /// The sink's string and closing text bound to locals, for a body that
    /// reads them in more than one arm.
    fn named(&mut self, sink: Sink, frame: &mut Frame) -> (Vec<typed::Stmt>, Sink) {
        let (str_ty, strs) = (self.str_ty(), Ty::array(self.str_ty()));
        let acc = frame.local("acc", &str_ty);
        let close = frame.local("close", &strs);
        let stmts = vec![
            self.let_(acc, str_ty, sink.acc),
            self.let_(close, strs, sink.close),
        ];
        let sink = Sink {
            acc: self.local_expr(acc, &str_ty),
            close: self.local_expr(close, &strs),
        };
        (stmts, sink)
    }

    /// An empty list of closing text.
    fn closers(&self) -> Expr {
        let elem = self.str_ty();
        Expr::new(
            ExprKind::Array {
                elem,
                elems: Vec::new(),
            },
            Ty::array(elem),
            Span::NONE,
        )
    }

    /// `close` with `owed` added, innermost.
    fn pushed(&mut self, close: Expr, owed: Expr) -> Expr {
        let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        let ty = close.ty;
        self.rt("list.push", vec![close, unit, owed], ty)
    }

    /// `acc` with the closing text in `close` appended, innermost first.
    fn flush(&mut self, acc: Expr, close: Expr) -> Option<Expr> {
        let str_ty = self.str_ty();
        let f = self.flusher()?;
        Some(self.call(f, vec![acc, close, self.int_lit(0)], str_ty))
    }

    /// `flush(acc, close, i)`, which appends `close`'s text from its `i`th
    /// last, minted once and written as the loop `middle::tail_calls` makes.
    fn flusher(&mut self) -> Option<FuncIdx> {
        if let Some(f) = self.flush {
            return Some(f);
        }
        let (str_ty, int) = (self.str_ty(), self.prim_ty(Prim::I64));
        let strs = Ty::array(str_ty);
        let mut frame = Frame::new();
        let acc = frame.param("acc", &str_ty);
        let close = frame.param("close", &strs);
        let i = frame.param("i", &int);
        let s = frame.local("s", &str_ty);
        let (acc, close, ie) = (
            self.local_expr(acc, &str_ty),
            self.local_expr(close, &strs),
            self.local_expr(i, &int),
        );
        let n = self.rt("list.length", vec![close.clone()], int);
        let stop = self.prim_test(PrimOp::Ge, Prim::I64, ie.clone(), n.clone());
        let at = Expr::new(
            ExprKind::Prim {
                op: PrimOp::Sub,
                prim: Prim::I64,
                args: Box::new([self.minus_one(n), ie.clone()]),
            },
            int,
            Span::NONE,
        );
        let f = self.concat();
        let appended = self.call(f, vec![acc.clone(), self.local_expr(s, &str_ty)], str_ty);
        let again = Expr::new(
            ExprKind::Continue {
                func: None,
                entry: 0,
                args: vec![appended, close.clone(), self.plus_one(ie)],
            },
            str_ty,
            Span::NONE,
        );
        let step = self.on_index_of(close, at, s, str_ty, again, acc.clone())?;
        let body = self.choose(stop, acc, step, str_ty);
        let body = Expr::new(
            ExprKind::Loop {
                entries: vec![body],
            },
            str_ty,
            Span::NONE,
        );
        let f = self.mint("derive$flush", frame, body, str_ty);
        self.flush = Some(f);
        Some(f)
    }

    /// `acc` with a run of strings appended. The run is joined first, so it
    /// is one append.
    fn append(&mut self, acc: Expr, run: Vec<Part>) -> Expr {
        let s = self.one_string(run);
        let f = self.concat();
        self.call(f, vec![acc, s], self.str_ty())
    }

    /// Parts as one string: a literal where they are one text, and joined
    /// otherwise. Every run of parts opens and closes with text, so one that
    /// is not text is never alone.
    fn one_string(&mut self, parts: Vec<Part>) -> Expr {
        match parts.as_slice() {
            [Part::Text(t)] => self.str_lit(t),
            _ => self.joined(parts),
        }
    }

    /// `str.concat`, as a function every worker appends through. It takes its
    /// left side (`middle::rc`'s `TAKEN_NATIVELY`), so a unique string grows
    /// in place.
    fn concat(&mut self) -> FuncIdx {
        if let Some(f) = self.concat {
            return f;
        }
        let str_ty = self.str_ty();
        let mut frame = Frame::new();
        frame.param("acc", &str_ty);
        frame.param("s", &str_ty);
        let idx = self.funcs.push(Func {
            symbol: "derive$concat".into(),
            debug_name: "derive$concat".into(),
            params: frame.params,
            locals: frame.locals,
            kind: FuncKind::Intrinsic("str.concat".into()),
            ret: str_ty,
            desc: None,
            env: false,
            span: Span::NONE,
        });
        self.concat = Some(idx);
        idx
    }

    /// The rendered pieces of one value, joined by a **single shared call**
    /// rather than by a chain of concatenations written out at the site.
    ///
    /// `middle::lower` turns a `Template` of *k* parts into *k*−1 `str.concat`
    /// calls and, because every intermediate is a fresh block this generator
    /// owns, *k*−1 more drops — and a drop of a `Str` is four CLIF blocks
    /// inline. A derived `show` writes one such template **per variant**, so an
    /// enum of twenty three-field variants pays for sixty joins and ninety
    /// drops in one function body, which is where `enum-heavy`'s native row
    /// went: turning `Show` on took it from 97.9 k lines/s to 20.8 k, with
    /// 1,221 ms of the 1,251 ms difference inside `emit`.
    ///
    /// The chain itself is not wrong, and this does not replace it — it moves
    /// it. [`Generator::joiner`] mints one function per *arity* for the whole
    /// program, whose body is that same template, so the chain is emitted once
    /// per arity instead of once per variant. What is left at the site is one
    /// call with *k* string arguments, and no intermediate for anyone to drop.
    fn joined(&mut self, parts: Vec<Part>) -> Expr {
        // Every caller opens and closes around at least one hole, so there
        // are three parts or more.
        let merged = merge(parts);
        // Past the chain, `middle::lower` joins a template with one runtime
        // call over a list it builds in place, so at the site it costs what a
        // joiner call would. A joiner of that arity would cost far more: every
        // part a parameter, each given a count to go into the list, and each
        // dropped again by the caller once the call returns.
        if merged.len() > lower::CONCAT_CHAIN_MAX {
            return self.template_of(merged);
        }
        let f = self.joiner(merged.len());
        let args: Vec<Expr> = merged
            .into_iter()
            .map(|p| match p {
                Part::Text(t) => self.str_lit(&t),
                Part::Str(e) | Part::Into(_, e) => e,
            })
            .collect();
        let ret = self.str_ty();
        self.call(f, args, ret)
    }

    /// The function that concatenates `n` strings, minted on first use and
    /// shared by every generated body in the program.
    ///
    /// It is deliberately unqualified, so it lands in the root codegen unit:
    /// there are as many of these as there are distinct arities in the whole
    /// program — a dozen or so — and giving them a module would mean minting
    /// one per module instead.
    fn joiner(&mut self, n: usize) -> FuncIdx {
        if let Some(f) = self.joiners.get(&n) {
            return *f;
        }
        // A program that shows a value has `Str`, the type `show` answers.
        let str_ty = self.str_ty();
        let mut frame = Frame::new();
        let mut parts = Vec::with_capacity(n);
        for i in 0..n {
            let p = frame.param(&format!("p{i}"), &str_ty);
            parts.push(TemplatePart::Hole(self.local_expr(p, &str_ty)));
        }
        let body = Expr::new(ExprKind::Template { parts }, str_ty, Span::NONE);
        let idx = self.funcs.push(Func {
            symbol: format!("derive$join${n}"),
            debug_name: format!("derive$join${n}"),
            params: frame.params,
            locals: frame.locals,
            kind: FuncKind::Body(body),
            ret: str_ty,
            desc: None,
            env: false,
            span: Span::NONE,
        });
        self.joiners.insert(n, idx);
        idx
    }

    /// A template over parts already merged.
    ///
    /// Every hole in a generated template is already a `Str`, so a backend
    /// needs no per-type rendering to lower one: it is concatenation.
    fn template_of(&self, merged: Vec<Part>) -> Expr {
        let parts = merged
            .into_iter()
            .map(|p| match p {
                Part::Text(t) => TemplatePart::Text(t.as_str().into()),
                Part::Str(e) | Part::Into(_, e) => TemplatePart::Hole(e),
            })
            .collect();
        Expr::new(ExprKind::Template { parts }, self.str_ty(), Span::NONE)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "a level of `show` threads its sink, its value and its frame beside the fields it prints"
    )]
    fn show_fields(
        &mut self,
        name: &str,
        record: bool,
        fields: &[(String, FieldId, usize)],
        acc: Option<Sink>,
        x: Expr,
        tuple: bool,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let open = if tuple {
            "(".to_string()
        } else if record {
            format!("{name} {{ ")
        } else {
            format!("{name}(")
        };
        let close = if record { " }" } else { ")" };
        let mut parts: Vec<Part> = vec![Part::Text(open)];
        for (k, (fname, index, d)) in fields.iter().enumerate() {
            if k > 0 {
                parts.push(Part::Text(", ".into()));
            }
            // A tuple is never a record.
            if record {
                parts.push(Part::Text(format!("{fname}: ")));
            }
            let fty = self.ty_of(*d);
            let proj = self.project(x.clone(), *index, tuple, fty);
            parts.push(self.part(acc.is_some(), *d, proj)?);
        }
        parts.push(Part::Text(close.to_string()));
        self.rendered(acc, parts, frame)
    }

    // -- JSON ---------------------------------------------------------------

    fn json_lit(&self, name: &str, args: Vec<Expr>) -> Option<Expr> {
        let ty = self.result_ty(Op::ToJson);
        let v = self.env.json_variant(name)?;
        self.enum_lit(&ty, v, args)
    }

    fn json_array_ty(&self) -> Ty {
        Ty::array(self.result_ty(Op::ToJson))
    }

    fn json_array(&self, items: Vec<Expr>) -> Expr {
        let elem = self.result_ty(Op::ToJson);
        Expr::new(
            ExprKind::Array { elem, elems: items },
            Ty::array(elem),
            Span::NONE,
        )
    }

    fn json_members(&self, members: Vec<(String, Expr)>) -> Expr {
        let pair_ty = Ty::tuple([self.str_ty(), self.result_ty(Op::ToJson)]);
        let items: Vec<Expr> = members
            .into_iter()
            .map(|(k, v)| {
                Expr::new(
                    ExprKind::Tuple(vec![self.str_lit(&k), v]),
                    pair_ty,
                    Span::NONE,
                )
            })
            .collect();
        Expr::new(
            ExprKind::Array {
                elem: pair_ty,
                elems: items,
            },
            Ty::array(pair_ty),
            Span::NONE,
        )
    }

    /// The `Json` of a struct, a tuple or a variant's payload: an object of
    /// `fields` where `record`, and an array of them otherwise. Each field is
    /// its key, its descriptor and its value. Under `tag`, it is the payload
    /// of a one-member object keyed by the variant's name.
    ///
    /// Under a worker, with `open` the `Json` values left open around it, a
    /// value is as deep as its data, and a frame per level of it ran out of
    /// stack 100,000 deep. So the last field that can be deep is converted
    /// last, by a call in tail position ([`Generator::json_into`]), with the
    /// payload left open around it: written with `null` where the field goes,
    /// and filled in once the field is converted ([`Generator::fill`]).
    fn json_payload(
        &mut self,
        record: bool,
        mut fields: Vec<(String, usize, Expr)>,
        tag: Option<&str>,
        open: Option<Expr>,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let deep = fields.iter().rposition(|(_, d, _)| self.recursive(*d));
        let (Some(open), Some(k)) = (open.clone(), deep) else {
            let parts = fields
                .into_iter()
                .map(|(k, d, v)| (k, Some(d), v))
                .collect();
            let j = self.json_parts(record, parts, tag)?;
            return self.closed(j, open);
        };
        let (key, d, v) = fields.remove(k);
        let mut parts: Vec<(String, Option<usize>, Expr)> = fields
            .into_iter()
            .map(|(k, d, v)| (k, Some(d), v))
            .collect();
        parts.insert(k, (key, None, self.json_lit("Null", Vec::new())?));
        let payload = self.json_parts(record, parts, None)?;
        let mut open = open;
        if let Some(name) = tag {
            let null = self.json_lit("Null", Vec::new())?;
            let members = self.json_members(vec![(name.to_string(), null)]);
            let wrapper = self.json_lit("Object", vec![members])?;
            open = self.opened(open, wrapper, self.int_lit(0));
        }
        let open = self.opened(open, payload, self.int_lit(k));
        self.json_into(open, d, v, frame)
    }

    /// A value of the described type, which can be deep, converted, and the
    /// `Json` values left open around it filled in with it. An `Option` or a
    /// list is written out in place, so that the value it holds is
    /// converted in tail position too, and anything else is its worker's
    /// tail call.
    fn json_into(&mut self, open: Expr, desc: usize, x: Expr, frame: &mut Frame) -> Option<Expr> {
        let descs = std::rc::Rc::clone(&self.descs);
        let (json, frames, int) = (
            self.result_ty(Op::ToJson),
            self.frames_ty(),
            self.prim_ty(Prim::I64),
        );
        // Read in more than one arm, so named.
        let held = frame.local("open", &frames);
        let named = self.let_(held, frames, open);
        let open = self.local_expr(held, &frames);
        let body = match descs.get(desc)? {
            Desc::Option(inner) => {
                let ty = self.ty_of(desc);
                let inner_ty = self.ty_of(*inner);
                let v = frame.local("v", &inner_ty);
                let some =
                    self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, v, inner_ty)])?;
                // A payload that can itself be `null` is an array of one, so
                // `.Some(.None)` and `.None` stay apart.
                let around = if self.json_nullable(*inner) {
                    let null = self.json_lit("Null", Vec::new())?;
                    let one = self.json_array(vec![null]);
                    let one = self.json_lit("Array", vec![one])?;
                    self.opened(open.clone(), one, self.int_lit(0))
                } else {
                    open.clone()
                };
                let value = self.local_expr(v, &inner_ty);
                let body = self.json_into(around, *inner, value, frame)?;
                let null = self.json_lit("Null", Vec::new())?;
                let none = self.fill(null, open)?;
                let arms = vec![self.arm(some, body), self.arm(self.wild(&ty), none)];
                self.match_(x, arms, json)
            }
            // Every element but the last through `list_init`'s loop, then the
            // last left open in the array of them.
            Desc::Array(elem) => {
                let length = self.rt("list.length", vec![x.clone()], int);
                let last = frame.local("last", &int);
                let last_e = self.local_expr(last, &int);
                let init = self.list_init(Op::ToJson, *elem)?;
                let none = self.json_array(Vec::new());
                let walked = self.call(
                    init,
                    vec![none.clone(), x.clone(), self.int_lit(0), last_e.clone()],
                    none.ty,
                );
                let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
                let null = self.json_lit("Null", Vec::new())?;
                let items = self.rt("list.push", vec![walked, unit, null], none.ty);
                let items = self.json_lit("Array", vec![items])?;
                let around = self.opened(open.clone(), items, last_e.clone());
                let elem_ty = self.ty_of(*elem);
                let e = frame.local("x", &elem_ty);
                let value = self.local_expr(e, &elem_ty);
                let then = self.json_into(around, *elem, value, frame)?;
                let empty = self.json_lit("Array", vec![none])?;
                let empty = self.fill(empty, open)?;
                let body = self.on_index(x, last_e, e, *elem, then, empty)?;
                self.block(vec![self.let_(last, int, self.minus_one(length))], body)
            }
            Desc::Tuple(es) => {
                let mut parts: Vec<(String, usize, Expr)> = Vec::new();
                for (i, d) in es.entries() {
                    let fty = self.ty_of(*d);
                    parts.push((String::new(), *d, self.project(x.clone(), i, true, fty)));
                }
                self.json_payload(false, parts, None, Some(open), frame)?
            }
            _ => {
                let f = self.worker(Op::ToJson, desc)?;
                self.call(f, vec![x, open], json)
            }
        };
        Some(self.block(vec![named], body))
    }

    /// `(Json, Int)`: a `Json` value left open, and the index in it of the
    /// `null` that stands for a value still being converted.
    fn frame_ty(&self) -> Ty {
        Ty::tuple([self.result_ty(Op::ToJson), self.prim_ty(Prim::I64)])
    }

    fn frames_ty(&self) -> Ty {
        Ty::array(self.frame_ty())
    }

    /// No `Json` values left open.
    fn no_frames(&self) -> Expr {
        let elem = self.frame_ty();
        Expr::new(
            ExprKind::Array {
                elem,
                elems: Vec::new(),
            },
            Ty::array(elem),
            Span::NONE,
        )
    }

    /// `j` put in the innermost of the `Json` values left open in `open`, that
    /// one in the next, and so on out.
    fn fill(&mut self, j: Expr, open: Expr) -> Option<Expr> {
        let json = self.result_ty(Op::ToJson);
        let f = self.filler()?;
        Some(self.call(f, vec![j, open, self.int_lit(0)], json))
    }

    /// `j`; under a worker, put in the `Json` values left open around it.
    fn closed(&mut self, j: Expr, open: Option<Expr>) -> Option<Expr> {
        match open {
            Some(open) => self.fill(j, open),
            None => Some(j),
        }
    }

    /// `fill(j, open, i)`, which fills `open`'s frames from its `i`th last,
    /// minted once and written as the loop `middle::tail_calls` makes.
    fn filler(&mut self) -> Option<FuncIdx> {
        if let Some(f) = self.filler {
            return Some(f);
        }
        let (json, int) = (self.result_ty(Op::ToJson), self.prim_ty(Prim::I64));
        let (pair, frames) = (self.frame_ty(), self.frames_ty());
        let mut frame = Frame::new();
        let j = frame.param("j", &json);
        let open = frame.param("open", &frames);
        let i = frame.param("i", &int);
        let at = frame.local("at", &pair);
        let (j, open, ie, at_e) = (
            self.local_expr(j, &json),
            self.local_expr(open, &frames),
            self.local_expr(i, &int),
            self.local_expr(at, &pair),
        );
        let n = self.rt("list.length", vec![open.clone()], int);
        let stop = self.prim_test(PrimOp::Ge, Prim::I64, ie.clone(), n.clone());
        let index = Expr::new(
            ExprKind::Prim {
                op: PrimOp::Sub,
                prim: Prim::I64,
                args: Box::new([self.minus_one(n), ie.clone()]),
            },
            int,
            Span::NONE,
        );
        let parent = self.project(at_e.clone(), FieldId::FIRST, true, json);
        let k = self.project(at_e, FieldId::declared(1), true, int);
        let filled = self.filled(parent, k, j.clone(), &mut frame)?;
        let again = Expr::new(
            ExprKind::Continue {
                func: None,
                entry: 0,
                args: vec![filled, open.clone(), self.plus_one(ie)],
            },
            json,
            Span::NONE,
        );
        let step = self.on_index_of(open, index, at, pair, again, j.clone())?;
        let body = self.choose(stop, j, step, json);
        let body = Expr::new(
            ExprKind::Loop {
                entries: vec![body],
            },
            json,
            Span::NONE,
        );
        let f = self.mint("derive$fill", frame, body, json);
        self.filler = Some(f);
        Some(f)
    }

    /// `parent`, an array or an object, with its `k`th item or member's value
    /// replaced by `j`.
    fn filled(&mut self, parent: Expr, k: Expr, j: Expr, frame: &mut Frame) -> Option<Expr> {
        let json = self.result_ty(Op::ToJson);
        let items = self.json_array_ty();
        let member = Ty::tuple([self.str_ty(), json]);
        let members = Ty::array(member);
        let (xs, ms, m) = (
            frame.local("xs", &items),
            frame.local("ms", &members),
            frame.local("m", &member),
        );
        let unit = || Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        let array = self.variant_pattern(
            &json,
            self.env.json_variant("Array")?,
            &[(FieldId::FIRST, xs, items)],
        )?;
        let xs = self.local_expr(xs, &items);
        let replaced = self.rt(
            "list.replaceAt",
            vec![xs, unit(), k.clone(), j.clone()],
            items,
        );
        let in_array = self.json_lit("Array", vec![replaced])?;
        let object = self.variant_pattern(
            &json,
            self.env.json_variant("Object")?,
            &[(FieldId::FIRST, ms, members)],
        )?;
        let key = self.project(
            self.local_expr(m, &member),
            FieldId::FIRST,
            true,
            self.str_ty(),
        );
        let pair = Expr::new(ExprKind::Tuple(vec![key, j]), member, Span::NONE);
        let ms = self.local_expr(ms, &members);
        let replaced = self.rt(
            "list.replaceAt",
            vec![ms.clone(), unit(), k.clone(), pair],
            members,
        );
        let in_object = self.json_lit("Object", vec![replaced])?;
        let in_object = self.on_index_of(ms, k, m, member, in_object, parent.clone())?;
        let other = self.arm(self.wild(&json), parent.clone());
        Some(self.match_(
            parent,
            vec![
                self.arm(array, in_array),
                self.arm(object, in_object),
                other,
            ],
            json,
        ))
    }

    /// `open` with `j` left open at index `at`, innermost.
    fn opened(&mut self, open: Expr, j: Expr, at: Expr) -> Expr {
        let pair = Expr::new(ExprKind::Tuple(vec![j, at]), self.frame_ty(), Span::NONE);
        let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        let ty = open.ty;
        self.rt("list.push", vec![open, unit, pair], ty)
    }

    /// [`Generator::json_payload`]'s `Json`, written out. A field with a
    /// descriptor is converted here, and one without is a `Json` already.
    fn json_parts(
        &mut self,
        record: bool,
        fields: Vec<(String, Option<usize>, Expr)>,
        tag: Option<&str>,
    ) -> Option<Expr> {
        let mut members: Vec<(String, Expr)> = Vec::new();
        for (k, d, v) in fields {
            let j = match d {
                Some(d) => self.at(Op::ToJson, d, vec![v])?,
                None => v,
            };
            members.push((k, j));
        }
        let payload = if record {
            let obj = self.json_members(members);
            self.json_lit("Object", vec![obj])?
        } else {
            let arr = self.json_array(members.into_iter().map(|(_, v)| v).collect());
            self.json_lit("Array", vec![arr])?
        };
        match tag {
            Some(name) => {
                let wrapper = self.json_members(vec![(name.to_string(), payload)]);
                self.json_lit("Object", vec![wrapper])
            }
            None => Some(payload),
        }
    }

    /// Whether a value of the described type can be written as `null`: `()`,
    /// and an `Option`.
    fn json_nullable(&self, desc: usize) -> bool {
        matches!(self.descs.get(desc), Some(Desc::Unit | Desc::Option(_)))
    }

    /// `x`'s `Json`; under a worker, with `open` the `Json` values left open
    /// around it, those filled in with it ([`Generator::json_payload`]).
    fn json_of(
        &mut self,
        desc: usize,
        x: Expr,
        frame: &mut Frame,
        open: Option<Expr>,
    ) -> Option<Expr> {
        let json = self.result_ty(Op::ToJson);
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            // A number keeps its text, which is its `show`.
            Desc::Prim(p) if intrinsic_keys::json_arm(*p).is_none() => {
                let ty = self.ty_of(desc);
                let str_ty = self.str_ty();
                let text = self.intrinsic("derivePrimShow", vec![ty], vec![x], str_ty);
                self.json_lit("Num", vec![text])
            }
            Desc::Prim(_) => {
                let ty = self.ty_of(desc);
                Some(self.intrinsic("derivePrimJson", vec![ty], vec![x], json))
            }
            Desc::Unit => self.json_lit("Null", Vec::new()),
            Desc::Flags {
                record,
                fields,
                prim,
                ..
            } => {
                let word = self.word(desc, *prim, fields.len());
                let mut items: Vec<(String, Expr)> = Vec::new();
                for (i, f) in fields.iter().enumerate() {
                    let bit = word.bit(x.clone(), i);
                    let one = self.intrinsic("derivePrimJson", vec![word.bool_ty], vec![bit], json);
                    items.push((f.name.clone(), one));
                }
                if *record {
                    let obj = self.json_members(items);
                    self.json_lit("Object", vec![obj])
                } else {
                    let arr = self.json_array(items.into_iter().map(|(_, v)| v).collect());
                    self.json_lit("Array", vec![arr])
                }
            }
            Desc::Struct { record, fields, .. } => {
                let mut parts: Vec<(String, usize, Expr)> = Vec::new();
                for (i, f) in fields.entries() {
                    if f.ghost {
                        continue;
                    }
                    let fty = self.ty_of(f.ty);
                    let proj = self.project(x.clone(), i, false, fty);
                    parts.push((f.name.clone(), f.ty, proj));
                }
                self.json_payload(*record, parts, None, open, frame)
            }
            Desc::Tuple(es) => {
                let mut parts: Vec<(String, usize, Expr)> = Vec::new();
                for (i, d) in es.entries() {
                    let fty = self.ty_of(*d);
                    let proj = self.project(x.clone(), i, true, fty);
                    parts.push((String::new(), *d, proj));
                }
                self.json_payload(false, parts, None, open, frame)
            }
            Desc::Array(_) if let Some(open) = open => self.json_into(open, desc, x, frame),
            Desc::Array(elem) => {
                let elem_ty = self.ty_of(*elem);
                let f = self.request(Op::ToJson, *elem)?;
                let ptr = self.fn_ref(f, vec![elem_ty], json);
                let mapped = self.intrinsic(
                    "deriveArrayJson",
                    vec![elem_ty],
                    vec![x, ptr],
                    self.json_array_ty(),
                );
                self.json_lit("Array", vec![mapped])
            }
            Desc::Option(_) if let Some(open) = open => self.json_into(open, desc, x, frame),
            Desc::Option(inner) => {
                let ty = self.ty_of(desc);
                let inner_ty = self.ty_of(*inner);
                let v = frame.local("v", &inner_ty);
                let some =
                    self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, v, inner_ty)])?;
                let mut body = self.at(Op::ToJson, *inner, vec![self.local_expr(v, &inner_ty)])?;
                // A payload that can itself be `null` is an array of one, so
                // `.Some(.None)` and `.None` stay apart.
                if self.json_nullable(*inner) {
                    let arr = self.json_array(vec![body]);
                    body = self.json_lit("Array", vec![arr])?;
                }
                let null = self.json_lit("Null", Vec::new())?;
                Some(self.match_(
                    x,
                    vec![self.arm(some, body), self.arm(self.wild(&ty), null)],
                    json,
                ))
            }
            Desc::Enum { variants, .. } => {
                let ty = self.ty_of(desc);
                let mut arms: Vec<Arm> = Vec::new();
                for (vi, v) in variants.entries() {
                    let mut binds: Binds = Vec::new();
                    for (fi, f) in v.fields.entries() {
                        let fty = self.ty_of(f.ty);
                        binds.push((fi, frame.local("v", &fty), fty));
                    }
                    let pat = self.variant_pattern(&ty, vi, &binds)?;
                    // Externally tagged: a variant with no payload is its own
                    // name, and one with a payload is a one-member object.
                    let body = if v.fields.is_empty() {
                        let name = self.str_lit(&v.name);
                        let j = self.json_lit("Str", vec![name])?;
                        self.closed(j, open.clone())?
                    } else {
                        let mut parts: Vec<(String, usize, Expr)> = Vec::new();
                        for (k, f) in v.fields.iter().enumerate() {
                            let (_, l, lt) = binds.get(k)?;
                            parts.push((f.name.clone(), f.ty, self.local_expr(*l, lt)));
                        }
                        let tag = Some(v.name.as_str());
                        self.json_payload(v.record, parts, tag, open.clone(), frame)?
                    };
                    arms.push(self.arm(pat, body));
                }
                Some(self.match_(x, arms, json))
            }
            Desc::Members { list, to, .. } => {
                let xs = self.members_of(*to, *list, x);
                match open {
                    Some(open) => self.json_into(open, *list, xs, frame),
                    None => self.at(Op::ToJson, *list, vec![xs]),
                }
            }
            Desc::Opaque(_) => None,
        }
    }

    // -- decoding -----------------------------------------------------------
    //
    // `runtime.js`'s `$json_into`, one function per shape. Every decoder is
    // `(j: Json, p: Str): Result<T, DecodeError>`, where `p` is the path `j`
    // sits at, and a failure is the `DecodeError` the walk there throws: the
    // same path and the same words.

    /// `Result<T, DecodeError>`.
    fn decoded(&self, ty: &Ty) -> Option<Ty> {
        let d = self.env.decoding?;
        Some(Ty::con(d.result, [*ty, d.error]))
    }

    fn json_ty(&self) -> Ty {
        self.env.decoding.map(|d| d.json).unwrap_or(Ty::ERROR)
    }

    /// A decoder's path ([`Generator::path_of`]): `[(Str, Json)]`, one block.
    fn path_ty(&self) -> Ty {
        Ty::array(Ty::tuple([self.str_ty(), self.json_ty()]))
    }

    fn error_ty(&self) -> Ty {
        self.env.decoding.map(|d| d.error).unwrap_or(Ty::ERROR)
    }

    fn option_of(&self, ty: Ty) -> Option<Ty> {
        Some(Ty::con(self.env.option?, [ty]))
    }

    fn prim_ty(&self, p: Prim) -> Ty {
        p.pick(&self.env.prims)
    }

    fn int_lit(&self, n: usize) -> Expr {
        let v = typed::Magnitude::new(n as u128);
        Expr::new(ExprKind::Int(v, false), self.prim_ty(Prim::I64), Span::NONE)
    }

    fn plus_one(&self, i: Expr) -> Expr {
        let args = Box::new([i, self.int_lit(1)]);
        let int = self.prim_ty(Prim::I64);
        Expr::new(
            ExprKind::Prim {
                op: PrimOp::Add,
                prim: Prim::I64,
                args,
            },
            int,
            Span::NONE,
        )
    }

    fn ok(&self, ty: &Ty, v: Expr) -> Option<Expr> {
        self.enum_lit(&self.decoded(ty)?, RESULT_OK, vec![v])
    }

    fn fail(&self, ty: &Ty, e: Expr) -> Option<Expr> {
        self.enum_lit(&self.decoded(ty)?, RESULT_ERR, vec![e])
    }

    /// `.Err(.WrongType { path: p, wanted, found: found(j) })` at `ty`.
    fn wrong(&mut self, ty: &Ty, p: Expr, wanted: &str, j: Expr) -> Option<Expr> {
        let f = self.helper(Helper::Wrong)?;
        let e = self.call(f, vec![p, self.str_lit(wanted), j], self.error_ty());
        self.fail(ty, e)
    }

    /// `.Err(.UnknownVariant { path: p, tag })` at `ty`.
    fn unknown(&mut self, ty: &Ty, p: Expr, tag: Expr) -> Option<Expr> {
        let p = self.text(p)?;
        let e = self.enum_lit(&self.error_ty(), DECODE_UNKNOWN_VARIANT, vec![p, tag])?;
        self.fail(ty, e)
    }

    /// `p` with a literal suffix: `$.name`, `$[0]`.
    fn path(&mut self, p: Expr, suffix: &str) -> Option<Expr> {
        self.path_of(p, self.str_lit(suffix))
    }

    /// `p` with `suffix` after it.
    ///
    /// A path is a list of one `(suffix, .Object(p))` that shares the path
    /// it extends, on a root `[("$", .Null)]`, so that a path costs the same
    /// however deep the value. A list is one block, so sharing or dropping a
    /// path is one count, where a bare `Json` is a match on its variant. Written as text it was copied at every level, and a
    /// value 100,000 deep kept 40 GB of paths. Only an error writes it out
    /// ([`Helper::Text`]). Built by one function, [`Helper::At`], so a field
    /// costs a call.
    fn path_of(&mut self, p: Expr, suffix: Expr) -> Option<Expr> {
        let f = self.helper(Helper::At)?;
        Some(self.call(f, vec![p, suffix], self.path_ty()))
    }

    /// `[(name, parent)]`, one level of a path ([`Generator::path_of`]).
    fn member(&self, name: Expr, parent: Expr) -> Expr {
        let pair = Ty::tuple([self.str_ty(), self.json_ty()]);
        let member = Expr::new(ExprKind::Tuple(vec![name, parent]), pair, Span::NONE);
        Expr::new(
            ExprKind::Array {
                elem: pair,
                elems: vec![member],
            },
            self.path_ty(),
            Span::NONE,
        )
    }

    /// The text of the path `p`.
    fn text(&mut self, p: Expr) -> Option<Expr> {
        let f = self.helper(Helper::Text)?;
        let strs = Ty::array(self.str_ty());
        let none = Expr::new(
            ExprKind::Array {
                elem: self.str_ty(),
                elems: Vec::new(),
            },
            strs,
            Span::NONE,
        );
        Some(self.call(f, vec![p, none], self.str_ty()))
    }

    /// `x?` on a `Result`, which leaves the decoder with the same error.
    fn tried(&self, x: Expr, payload: Ty) -> Expr {
        let kind = ExprKind::Try {
            base: Box::new(x),
            kind: typed::OptionOrResult::Result,
        };
        Expr::new(kind, payload, Span::NONE)
    }

    fn binding(&self, local: LocalId, ty: Ty) -> Pattern {
        Pattern {
            kind: PatKind::Bind { local, sub: None },
            ty,
            span: Span::NONE,
        }
    }

    fn let_(&self, local: LocalId, ty: Ty, value: Expr) -> typed::Stmt {
        typed::Stmt::Let {
            pattern: self.binding(local, ty),
            value,
            span: Span::NONE,
        }
    }

    fn block(&self, stmts: Vec<typed::Stmt>, tail: Expr) -> Expr {
        let ty = tail.ty;
        Expr::new(
            ExprKind::Block {
                stmts,
                tail: Some(Box::new(tail)),
            },
            ty,
            Span::NONE,
        )
    }

    /// `xs[i]`, which is an `Option`.
    fn index(&self, xs: Expr, i: Expr, elem: Ty) -> Option<Expr> {
        let kind = ExprKind::Index {
            base: Box::new(xs),
            index: Box::new(i),
            elem,
        };
        Some(Expr::new(kind, self.option_of(elem)?, Span::NONE))
    }

    /// `match j { .V(x) => then, _ => otherwise }` over a `Json`, binding the
    /// payload to `x` where there is one.
    fn on_json(
        &self,
        j: Expr,
        variant: &str,
        x: Option<(LocalId, Ty)>,
        then: Expr,
        otherwise: Expr,
    ) -> Option<Expr> {
        let json = self.json_ty();
        let vi = self.env.json_variant(variant)?;
        let pat = match x {
            Some((l, t)) => self.variant_pattern(&json, vi, &[(FieldId::FIRST, l, t)])?,
            None => self.tag_pattern(&json, vi)?,
        };
        let ty = then.ty;
        Some(self.match_(
            j,
            vec![self.arm(pat, then), self.arm(self.wild(&json), otherwise)],
            ty,
        ))
    }

    /// `let v = decode(j, p, suffix)?;`, and `v`: the value at `suffix`
    /// after the path `p` ([`Generator::path_of`]). On the way to a [`Hole`], the
    /// value is decoded in place instead, and at the hole it is the decoded
    /// level the hole holds, where it holds one. A hole is handed only to
    /// a part that reaches its target.
    #[allow(
        clippy::too_many_arguments,
        reason = "a decoder threads the value, its path, the statements and the frame beside what it decodes"
    )]
    fn decode_into(
        &mut self,
        desc: usize,
        j: Expr,
        p: Expr,
        suffix: Expr,
        stmts: &mut Vec<typed::Stmt>,
        frame: &mut Frame,
        hole: Option<&Hole>,
    ) -> Option<Expr> {
        let ty = self.ty_of(desc);
        let ret = self.decoded(&ty)?;
        let got = match hole {
            Some(h) if desc != h.target => {
                let json = self.json_ty();
                let (jl, pl) = (frame.local("j", &json), frame.local("p", &self.path_ty()));
                stmts.push(self.let_(jl, json, j));
                let at = self.path_of(p, suffix)?;
                stmts.push(self.let_(pl, self.path_ty(), at));
                self.decode(desc, jl, pl, frame, Some(h))?
            }
            _ => {
                let f = self.request(Op::FromJson, desc)?;
                let call = self.call(f, vec![j, p, suffix], ret);
                match hole {
                    Some(h) => {
                        let r = frame.local("r", &ret);
                        let some = self.variant_pattern(
                            &h.r.ty,
                            OPTION_SOME,
                            &[(FieldId::FIRST, r, ret)],
                        )?;
                        let arms = vec![
                            self.arm(some, self.local_expr(r, &ret)),
                            self.arm(self.wild(&h.r.ty), call),
                        ];
                        self.match_(h.r.clone(), arms, ret)
                    }
                    None => call,
                }
            }
        };
        let v = frame.local("v", &ty);
        stmts.push(self.let_(v, ty, self.tried(got, ty)));
        Some(self.local_expr(v, &ty))
    }

    /// The body of one decoder.
    fn decode(
        &mut self,
        desc: usize,
        j: LocalId,
        p: LocalId,
        frame: &mut Frame,
        hole: Option<&Hole>,
    ) -> Option<Expr> {
        let ty = self.ty_of(desc);
        let je = self.local_expr(j, &self.json_ty());
        let pe = self.local_expr(p, &self.path_ty());
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            Desc::Prim(prim) => self.decode_prim(*prim, &ty, je, pe, frame),
            Desc::Unit => {
                let unit = Expr::new(ExprKind::Unit, ty, Span::NONE);
                let then = self.ok(&ty, unit)?;
                let otherwise = self.wrong(&ty, pe, "null", je.clone())?;
                self.on_json(je, "Null", None, then, otherwise)
            }
            Desc::Option(inner) => {
                // `null` is absent, and anything else is the payload — inside
                // an array of one when the payload can be `null` too.
                let none = self.enum_lit(&ty, OPTION_NONE, Vec::new())?;
                let absent = self.ok(&ty, none)?;
                let present = if self.json_nullable(*inner) {
                    let some = Build::Variant(ty, OPTION_SOME);
                    self.decode_array(&ty, je.clone(), pe, &[*inner], some, frame, hole)?
                } else {
                    let mut stmts = Vec::new();
                    let none = self.str_lit("");
                    let v =
                        self.decode_into(*inner, je.clone(), pe, none, &mut stmts, frame, hole)?;
                    let some = self.enum_lit(&ty, OPTION_SOME, vec![v])?;
                    self.block(stmts, self.ok(&ty, some)?)
                };
                self.on_json(je, "Null", None, absent, present)
            }
            Desc::Struct {
                record: true,
                fields,
                ..
            } => {
                let members: Vec<(String, usize)> =
                    fields.iter().map(|f| (f.name.clone(), f.ty)).collect();
                self.decode_object(&ty, je, pe, &members, Build::Struct(ty), frame, hole)
            }
            Desc::Struct {
                record: false,
                fields,
                ..
            } => {
                let items: Vec<usize> = fields.iter().map(|f| f.ty).collect();
                self.decode_array(&ty, je, pe, &items, Build::Struct(ty), frame, hole)
            }
            Desc::Flags {
                record,
                fields,
                prim,
                ..
            } => {
                let build = Build::Flags(self.word(desc, *prim, fields.len()));
                if *record {
                    let members: Vec<(String, usize)> =
                        fields.iter().map(|f| (f.name.clone(), f.ty)).collect();
                    self.decode_object(&ty, je, pe, &members, build, frame, None)
                } else {
                    let items: Vec<usize> = fields.iter().map(|f| f.ty).collect();
                    self.decode_array(&ty, je, pe, &items, build, frame, None)
                }
            }
            Desc::Tuple(es) => {
                let items = es.as_slice();
                self.decode_array(&ty, je, pe, items, Build::Tuple(ty), frame, hole)
            }
            Desc::Array(elem) => self.decode_list(&ty, *elem, je, pe, frame, hole),
            Desc::Enum { variants, .. } => self.decode_enum(&ty, variants, je, pe, frame, hole),
            // The members' list, then the set `indexset.of` builds from it.
            Desc::Members { list, from, .. } => {
                let mut stmts = Vec::new();
                let none = self.str_lit("");
                let xs = self.decode_into(*list, je, pe, none, &mut stmts, frame, None)?;
                let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
                let set = self.call(*from, vec![unit, xs], ty);
                let done = self.ok(&ty, set)?;
                Some(self.block(stmts, done))
            }
            Desc::Opaque(_) => None,
        }
    }

    /// A primitive: the one `Json` variant it is written as and, for a number,
    /// whether the type holds it.
    fn decode_prim(
        &mut self,
        prim: Prim,
        ty: &Ty,
        je: Expr,
        pe: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let (variant, payload, wanted) = match prim {
            Prim::Bool => ("Bool", Prim::Bool, "a boolean".to_string()),
            Prim::Str | Prim::Template => ("Str", Prim::Str, "a string".to_string()),
            Prim::Char => ("Str", Prim::Str, "a one-character string".to_string()),
            Prim::F32 => ("Num", Prim::Str, F32_WANTED.to_string()),
            p if p.is_float() => ("Num", Prim::Str, "a number".to_string()),
            p => ("Num", Prim::Str, integer_wanted(p)),
        };
        let payload_ty = self.prim_ty(payload);
        let x = frame.local("x", &payload_ty);
        let xe = self.local_expr(x, &payload_ty);
        let otherwise = self.wrong(ty, pe, &wanted, je.clone())?;
        let ret = otherwise.ty;
        let bool_ty = self.bool_ty();
        let both = |a: Expr, b: Expr| {
            let kind = ExprKind::And {
                lhs: Box::new(a),
                rhs: Box::new(b),
            };
            Expr::new(kind, bool_ty, Span::NONE)
        };
        // A number's text, read as the type: the double nearest it, or the
        // whole number it names exactly.
        let read = |this: &mut Self, key: &str, read_ty: Ty, frame: &mut Frame| {
            let v = frame.local("v", &read_ty);
            let opt = this.option_of(read_ty)?;
            let got = this.rt(key, vec![xe.clone()], opt);
            let some = this.variant_pattern(&opt, OPTION_SOME, &[(FieldId::FIRST, v, read_ty)])?;
            Some((got, opt, some, this.local_expr(v, &read_ty)))
        };
        let then = match prim {
            Prim::Bool | Prim::Str | Prim::Template => self.ok(ty, xe.clone())?,
            Prim::F64 | Prim::F32 => {
                let f64_ty = self.prim_ty(Prim::F64);
                let (got, opt, some, v) = read(self, "str.toFloat", f64_ty, frame)?;
                let body = if prim == Prim::F64 {
                    self.ok(ty, v)?
                } else {
                    // The binary32 nearest the number, and a finite number past
                    // `F32`'s range refused rather than read as infinite: from
                    // `2^128 - 2^103` on, a double rounds to infinity.
                    let float = |x: f64| Expr::new(ExprKind::Float(x), f64_ty, Span::NONE);
                    let limit = 2f64.powi(128) - 2f64.powi(103);
                    let test = |op, x: f64| self.prim_test(op, Prim::F64, v.clone(), float(x));
                    let high = both(test(PrimOp::Ge, limit), test(PrimOp::Lt, f64::INFINITY));
                    let low = both(
                        test(PrimOp::Le, -limit),
                        test(PrimOp::Gt, f64::NEG_INFINITY),
                    );
                    let kind = ExprKind::Or {
                        lhs: Box::new(high),
                        rhs: Box::new(low),
                    };
                    let past = Expr::new(kind, bool_ty, Span::NONE);
                    let narrowed = self.rt("number.F64.wrapToF32", vec![v], *ty);
                    let got = self.ok(ty, narrowed)?;
                    self.choose(past, otherwise.clone(), got, ret)
                };
                let arms = vec![
                    self.arm(some, body),
                    self.arm(self.wild(&opt), otherwise.clone()),
                ];
                self.match_(got, arms, ret)
            }
            // One Unicode scalar value, which is one step of `str.length`.
            Prim::Char => {
                let int = self.prim_ty(Prim::I64);
                let len = self.rt("str.length", vec![xe.clone()], int);
                let one = self.prim_test(PrimOp::Eq, Prim::I64, len, self.int_lit(1));
                let opt = self.option_of(*ty)?;
                let args = vec![xe, self.int_lit(0)];
                let first = self.rt("str.charAt", args, opt);
                let c = frame.local("c", ty);
                let some = self.variant_pattern(&opt, OPTION_SOME, &[(FieldId::FIRST, c, *ty)])?;
                let got = self.ok(ty, self.local_expr(c, ty))?;
                let arms = vec![
                    self.arm(some, got),
                    self.arm(self.wild(&opt), otherwise.clone()),
                ];
                let read = self.match_(first, arms, ret);
                self.choose(one, read, otherwise.clone(), ret)
            }
            // A whole number the type holds, exactly: `json.wholeI64` reads
            // every integer type but `U64`, which has a reader of its own.
            p => {
                let int = self.prim_ty(Prim::I64);
                let wide = if p == Prim::U64 { *ty } else { int };
                let key = if p == Prim::U64 {
                    "json.wholeU64"
                } else {
                    "json.wholeI64"
                };
                let (got, opt, some, n) = read(self, key, wide, frame)?;
                let body = if wide == *ty {
                    self.ok(ty, n)?
                } else {
                    let bits = p.bits();
                    let (low, high): (i128, i128) = if p.is_signed() {
                        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
                    } else {
                        (0, (1i128 << bits) - 1)
                    };
                    let lit = |v: i128| {
                        let m = typed::Magnitude::new(v.unsigned_abs());
                        Expr::new(ExprKind::Int(m, v < 0), int, Span::NONE)
                    };
                    let above = self.prim_test(PrimOp::Ge, Prim::I64, n.clone(), lit(low));
                    let below = self.prim_test(PrimOp::Le, Prim::I64, n.clone(), lit(high));
                    let into = format!("number.I64.wrapTo{}", p.name());
                    let narrowed = self.rt(&into, vec![n], *ty);
                    let got = self.ok(ty, narrowed)?;
                    self.choose(both(above, below), got, otherwise.clone(), ret)
                };
                let arms = vec![
                    self.arm(some, body),
                    self.arm(self.wild(&opt), otherwise.clone()),
                ];
                self.match_(got, arms, ret)
            }
        };
        self.on_json(je, variant, Some((x, payload_ty)), then, otherwise)
    }

    /// A value built from its decoded parts.
    fn build(&self, build: Build, vals: Vec<Expr>) -> Option<Expr> {
        match build {
            Build::Struct(ty) => {
                let con = ty.head()?;
                let targs = match ty.kind() {
                    TyKind::Con(_, a) => a.to_vec(),
                    _ => Vec::new(),
                };
                Some(Expr::new(
                    ExprKind::StructLit {
                        con,
                        targs,
                        fields: vals,
                    },
                    ty,
                    Span::NONE,
                ))
            }
            Build::Tuple(ty) => Some(Expr::new(ExprKind::Tuple(vals), ty, Span::NONE)),
            Build::Flags(word) => Some(word.pack(vals)),
            Build::Variant(ty, vi) => self.enum_lit(&ty, vi, vals),
        }
    }

    /// An object with these members, in any order, and any others ignored.
    #[allow(
        clippy::too_many_arguments,
        reason = "a decoder threads the value, its path, the statements and the frame beside what it decodes"
    )]
    fn decode_object(
        &mut self,
        ty: &Ty,
        je: Expr,
        pe: Expr,
        members: &[(String, usize)],
        build: Build,
        frame: &mut Frame,
        hole: Option<&Hole>,
    ) -> Option<Expr> {
        let deep = self.deepest(members.iter().map(|(_, d)| *d), hole);
        let json = self.json_ty();
        let entries_ty = Ty::array(Ty::tuple([self.str_ty(), json]));
        let es = frame.local("es", &entries_ty);
        let member = self.helper(Helper::Member)?;
        let found_ty = self.decoded(&json)?;
        let mut stmts = Vec::new();
        let mut vals = Vec::new();
        for (i, (name, d)) in members.iter().enumerate() {
            let args = vec![
                self.local_expr(es, &entries_ty),
                self.str_lit(name),
                pe.clone(),
                self.int_lit(0),
            ];
            let found = self.call(member, args, found_ty);
            let m = frame.local("m", &json);
            stmts.push(self.let_(m, json, self.tried(found, json)));
            let at = self.str_lit(&format!(".{name}"));
            let m = self.local_expr(m, &json);
            let h = hole.filter(|_| deep == Some(i));
            vals.push(self.decode_into(*d, m, pe.clone(), at, &mut stmts, frame, h)?);
        }
        let then = self.block(stmts, self.ok(ty, self.build(build, vals)?)?);
        let otherwise = self.wrong(ty, pe, "an object", je.clone())?;
        self.on_json(je, "Object", Some((es, entries_ty)), then, otherwise)
    }

    /// An array of exactly one element per item, each its own type.
    #[allow(
        clippy::too_many_arguments,
        reason = "a decoder threads the value, its path, the statements and the frame beside what it decodes"
    )]
    fn decode_array(
        &mut self,
        ty: &Ty,
        je: Expr,
        pe: Expr,
        items: &[usize],
        build: Build,
        frame: &mut Frame,
        hole: Option<&Hole>,
    ) -> Option<Expr> {
        let deep = self.deepest(items.iter().copied(), hole);
        let json = self.json_ty();
        let xs_ty = Ty::array(json);
        let xs = frame.local("xs", &xs_ty);
        let mut elems = Vec::new();
        let mut stmts = Vec::new();
        let mut vals = Vec::new();
        for (i, d) in items.iter().enumerate() {
            let e = frame.local("e", &json);
            elems.push(self.binding(e, json));
            let at = self.str_lit(&format!("[{i}]"));
            let e = self.local_expr(e, &json);
            let h = hole.filter(|_| deep == Some(i));
            vals.push(self.decode_into(*d, e, pe.clone(), at, &mut stmts, frame, h)?);
        }
        let exact = Pattern {
            kind: PatKind::Array {
                elem: json,
                elems,
                rest: typed::ArrayRest::None,
            },
            ty: xs_ty,
            span: Span::NONE,
        };
        let got = self.block(stmts, self.ok(ty, self.build(build, vals)?)?);
        let wanted = format!("an array of length {}", items.len());
        let short = self.wrong(ty, pe.clone(), &wanted, je.clone())?;
        let then = self.match_(
            self.local_expr(xs, &xs_ty),
            vec![self.arm(exact, got), self.arm(self.wild(&xs_ty), short)],
            self.decoded(ty)?,
        );
        let otherwise = self.wrong(ty, pe, "an array", je.clone())?;
        self.on_json(je, "Array", Some((xs, xs_ty)), then, otherwise)
    }

    /// `[T]`: an array, each element at `p[i]`.
    fn decode_list(
        &mut self,
        ty: &Ty,
        elem: usize,
        je: Expr,
        pe: Expr,
        frame: &mut Frame,
        hole: Option<&Hole>,
    ) -> Option<Expr> {
        let (json, int) = (self.json_ty(), self.prim_ty(Prim::I64));
        let xs_ty = Ty::array(json);
        let xs = frame.local("xs", &xs_ty);
        let xse = self.local_expr(xs, &xs_ty);
        let each = self.decode_each(ty, elem)?;
        let empty = Expr::new(
            ExprKind::Array {
                elem: self.ty_of(elem),
                elems: Vec::new(),
            },
            *ty,
            Span::NONE,
        );
        let ret = self.decoded(ty)?;
        let unit = || Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        let then = match hole.filter(|h| self.reaches(elem, h.target)) {
            // On the way to a hole, every element but the last through the
            // loop, then the last decoded in place.
            Some(h) => {
                let length = self.rt("list.length", vec![xse.clone()], int);
                let last = frame.local("last", &int);
                let last_e = self.local_expr(last, &int);
                let take = vec![xse.clone(), unit(), last_e.clone()];
                let init = self.rt("list.take", take, xs_ty);
                let args = vec![init, pe.clone(), self.int_lit(0), empty.clone()];
                let init = self.call(each, args, ret);
                let mut stmts = vec![];
                let init = {
                    let l = frame.local("init", ty);
                    stmts.push(self.let_(l, *ty, self.tried(init, *ty)));
                    self.local_expr(l, ty)
                };
                let e = frame.local("e", &json);
                let at = self.element(last_e.clone());
                let ee = self.local_expr(e, &json);
                let v = self.decode_into(elem, ee, pe.clone(), at, &mut stmts, frame, Some(h))?;
                let all = self.rt("list.push", vec![init, unit(), v], *ty);
                let step = self.block(stmts, self.ok(ty, all)?);
                let none = self.ok(ty, empty)?;
                let body = self.on_index_of(xse, last_e, e, json, step, none)?;
                self.block(vec![self.let_(last, int, self.minus_one(length))], body)
            }
            None => {
                let args = vec![xse, pe.clone(), self.int_lit(0), empty];
                self.call(each, args, ret)
            }
        };
        let otherwise = self.wrong(ty, pe, "an array", je.clone())?;
        self.on_json(je, "Array", Some((xs, xs_ty)), then, otherwise)
    }

    /// `each(xs: [Json], p: Path, i: Int, acc: [T]): Result<[T], DecodeError>`,
    /// which decodes from element `i` on. It is the loop `middle::tail_calls`
    /// makes of a function that tail-calls itself, written out because that
    /// pass has already run.
    fn decode_each(&mut self, ty: &Ty, elem: usize) -> Option<FuncIdx> {
        let json = self.json_ty();
        let xs_ty = Ty::array(json);
        let int = self.prim_ty(Prim::I64);
        let ret = self.decoded(ty)?;
        let mut frame = Frame::new();
        let xs = frame.param("xs", &xs_ty);
        let p = frame.param("p", &self.path_ty());
        let i = frame.param("i", &int);
        let acc = frame.param("acc", ty);
        let xse = self.local_expr(xs, &xs_ty);
        let pe = self.local_expr(p, &self.path_ty());
        let ie = self.local_expr(i, &int);
        let acce = self.local_expr(acc, ty);
        let at = self.index(xse.clone(), ie.clone(), json)?;
        let opt = at.ty;
        let e = frame.local("e", &json);
        let some = self.variant_pattern(&opt, OPTION_SOME, &[(FieldId::FIRST, e, json)])?;
        let suffix = self.element(ie.clone());
        let mut stmts = Vec::new();
        let ee = self.local_expr(e, &json);
        let v = self.decode_into(elem, ee, pe.clone(), suffix, &mut stmts, &mut frame, None)?;
        // `push` is declared with a context, which is dropped by position before
        // the runtime sees it (`runtime_table::Arg::Dropped`), so `()` stands in.
        let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        let pushed = self.rt("list.push", vec![acce.clone(), unit, v], *ty);
        let args = vec![xse, pe, self.plus_one(ie), pushed];
        let again = Expr::new(
            ExprKind::Continue {
                func: None,
                entry: 0,
                args,
            },
            ret,
            Span::NONE,
        );
        let step = self.block(stmts, again);
        let done = self.ok(ty, acce)?;
        let arms = vec![self.arm(some, step), self.arm(self.wild(&opt), done)];
        let body = self.match_(at, arms, ret);
        let body = Expr::new(
            ExprKind::Loop {
                entries: vec![body],
            },
            ret,
            Span::NONE,
        );
        let name = format!(
            "$derive$decs${}",
            short_hash(&self.shape_key(Op::FromJson, elem))
        );
        Some(self.mint(&name, frame, body, ret))
    }

    /// `p[i]`, with `i` shown.
    fn element_path(&mut self, p: Expr, i: Expr) -> Option<Expr> {
        let suffix = self.element(i);
        self.path_of(p, suffix)
    }

    /// `[i]`, with `i` shown.
    fn element(&self, i: Expr) -> Expr {
        let (int, str_ty) = (self.prim_ty(Prim::I64), self.str_ty());
        let shown = self.intrinsic("derivePrimShow", vec![int], vec![i], str_ty);
        self.template_of(vec![
            Part::Text("[".into()),
            Part::Str(shown),
            Part::Text("]".into()),
        ])
    }

    /// Whether a value of `desc` is one of `target`, or holds one through
    /// `Option`s, tuples and lists alone, all of which a decoder of `target`
    /// decodes in place on the way to a [`Hole`].
    fn reaches(&self, desc: usize, target: usize) -> bool {
        desc == target
            || match self.desc(desc) {
                Some(Desc::Option(inner) | Desc::Array(inner)) => self.reaches(*inner, target),
                Some(Desc::Tuple(es)) => es.as_slice().iter().any(|e| self.reaches(*e, target)),
                _ => false,
            }
    }

    /// Of these parts, the last on the way to `hole`'s target.
    fn deepest(&self, parts: impl Iterator<Item = usize>, hole: Option<&Hole>) -> Option<usize> {
        let target = hole?.target;
        parts
            .enumerate()
            .filter(|(_, d)| self.reaches(*d, target))
            .last()
            .map(|(i, _)| i)
    }

    /// `(Json, Json)`: a level of a deep value, its `Json` and the path to
    /// it.
    fn level_ty(&self) -> Ty {
        Ty::tuple([self.json_ty(), self.path_ty()])
    }

    /// No levels yet.
    fn no_levels(&self) -> Expr {
        let elem = self.level_ty();
        Expr::new(
            ExprKind::Array {
                elem,
                elems: Vec::new(),
            },
            Ty::array(elem),
            Span::NONE,
        )
    }

    /// The decoder of a struct or an enum that holds itself through its last
    /// such field, which a frame per level ran out of stack on 100,000 deep.
    /// It decodes a value one level at a time instead, in two loops.
    ///
    /// `down(j, p, levels)` follows the `Json` from each level to the next,
    /// matching shapes only ([`Generator::next_level`]), and keeps every
    /// level it passes. Where the next level isn't there, it decodes the last
    /// level whole, and `up(levels, i, r)` decodes each kept level going out,
    /// with `with(j, p, r)`: that level's decoder, with the field the next
    /// level sits in taken from `r`.
    ///
    /// The error is the same as the recursive decoder's: an error inside is
    /// passed out by each level's `r?`, after the fields before it, so a field
    /// that fails further out and earlier still wins.
    fn decode_worker(&mut self, desc: usize) -> Option<FuncIdx> {
        let descs = std::rc::Rc::clone(&self.descs);
        let parts: Vec<usize> = match descs.get(desc)? {
            Desc::Struct { fields, .. } => fields.iter().map(|f| f.ty).collect(),
            Desc::Enum { variants, .. } => variants
                .iter()
                .flat_map(|v| v.fields.iter().map(|f| f.ty))
                .collect(),
            _ => return None,
        };
        if !parts.iter().any(|d| self.reaches(*d, desc)) {
            return None;
        }
        let (json, int) = (self.json_ty(), self.prim_ty(Prim::I64));
        let (level, levels) = (self.level_ty(), Ty::array(self.level_ty()));
        let ty = self.ty_of(desc);
        let ret = self.decoded(&ty)?;
        let held = self.option_of(ret)?;
        let key = short_hash(&self.shape_key(Op::FromJson, desc));
        let looped = |body: Expr| {
            Expr::new(
                ExprKind::Loop {
                    entries: vec![body],
                },
                ret,
                Span::NONE,
            )
        };
        let again = |args: Vec<Expr>| {
            Expr::new(
                ExprKind::Continue {
                    func: None,
                    entry: 0,
                    args,
                },
                ret,
                Span::NONE,
            )
        };

        let mut frame = Frame::new();
        let j = frame.param("j", &json);
        let p = frame.param("p", &self.path_ty());
        let r = frame.param("r", &held);
        let hole = Hole {
            target: desc,
            r: self.local_expr(r, &held),
        };
        let body = self.decode(desc, j, p, &mut frame, Some(&hole))?;
        let with = self.mint(&format!("$derive$decw${key}"), frame, body, ret);

        let mut frame = Frame::new();
        let ls = frame.param("levels", &levels);
        let i = frame.param("i", &int);
        let r = frame.param("r", &ret);
        let at = frame.local("at", &level);
        let (ls, ie, r, at_e) = (
            self.local_expr(ls, &levels),
            self.local_expr(i, &int),
            self.local_expr(r, &ret),
            self.local_expr(at, &level),
        );
        let some_r = self.enum_lit(&held, OPTION_SOME, vec![r.clone()])?;
        let args = vec![
            self.project(at_e.clone(), FieldId::FIRST, true, json),
            self.project(at_e, FieldId::declared(1), true, self.path_ty()),
            some_r,
        ];
        let out = self.call(with, args, ret);
        let step = again(vec![ls.clone(), self.minus_one(ie.clone()), out]);
        let step = self.on_index_of(ls, self.minus_one(ie.clone()), at, level, step, r.clone())?;
        let stop = self.prim_test(PrimOp::Le, Prim::I64, ie, self.int_lit(0));
        let body = looped(self.choose(stop, r, step, ret));
        let up = self.mint(&format!("$derive$decu${key}"), frame, body, ret);

        let mut frame = Frame::new();
        let j = frame.param("j", &json);
        let p = frame.param("p", &self.path_ty());
        let ls = frame.param("levels", &levels);
        let next = self.next_level(desc, desc, j, p, &mut frame)?;
        let (je, pe, ls) = (
            self.local_expr(j, &json),
            self.local_expr(p, &self.path_ty()),
            self.local_expr(ls, &levels),
        );
        let q = frame.local("q", &level);
        let qe = self.local_expr(q, &level);
        let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
        let here = Expr::new(
            ExprKind::Tuple(vec![je.clone(), pe.clone()]),
            level,
            Span::NONE,
        );
        let kept = self.rt("list.push", vec![ls.clone(), unit, here], levels);
        let deeper = again(vec![
            self.project(qe.clone(), FieldId::FIRST, true, json),
            self.project(qe, FieldId::declared(1), true, self.path_ty()),
            kept,
        ]);
        let none = self.enum_lit(&held, OPTION_NONE, Vec::new())?;
        let last = self.call(with, vec![je, pe, none], ret);
        let length = self.rt("list.length", vec![ls.clone()], int);
        let out = self.call(up, vec![ls, length, last], ret);
        let opt = next.ty;
        let some = self.variant_pattern(&opt, OPTION_SOME, &[(FieldId::FIRST, q, level)])?;
        let arms = vec![self.arm(some, deeper), self.arm(self.wild(&opt), out)];
        let body = looped(self.match_(next, arms, ret));
        Some(self.mint(&format!("$derive$decd${key}"), frame, body, ret))
    }

    /// `.Some((j, p))` for the next level of `target` inside `j`, a `desc` at
    /// path `p`, and `.None` where its `Json` doesn't lead there. It follows
    /// the parts [`Generator::decode_into`] decodes in place, and checks only
    /// what it needs to find them: a level whose shape is wrong otherwise
    /// fails in `with` before it reads the level inside.
    fn next_level(
        &mut self,
        desc: usize,
        target: usize,
        j: LocalId,
        p: LocalId,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let (json, str_ty) = (self.json_ty(), self.str_ty());
        let level = self.level_ty();
        let opt = self.option_of(level)?;
        let none = self.enum_lit(&opt, OPTION_NONE, Vec::new())?;
        let (je, pe) = (
            self.local_expr(j, &json),
            self.local_expr(p, &self.path_ty()),
        );
        let descs = std::rc::Rc::clone(&self.descs);
        let d = descs.get(desc)?;
        let (record, parts): (bool, Vec<(String, usize)>) = match d {
            Desc::Option(inner) => {
                let on = if self.json_nullable(*inner) {
                    let parts = vec![(String::new(), *inner)];
                    self.next_in(false, &parts, target, je.clone(), pe, frame)?
                } else {
                    self.next_at(*inner, target, je.clone(), pe, frame)?
                };
                return self.on_json(je, "Null", None, none, on);
            }
            Desc::Array(elem) => {
                let xs_ty = Ty::array(json);
                let xs = frame.local("xs", &xs_ty);
                let xse = self.local_expr(xs, &xs_ty);
                let int = self.prim_ty(Prim::I64);
                let last = frame.local("last", &int);
                let last_e = self.local_expr(last, &int);
                let e = frame.local("e", &json);
                let at = self.element_path(pe, last_e.clone())?;
                let ee = self.local_expr(e, &json);
                let then = self.next_at(*elem, target, ee, at, frame)?;
                let found = self.on_index_of(xse.clone(), last_e, e, json, then, none.clone())?;
                let length = self.rt("list.length", vec![xse], int);
                let found = self.block(vec![self.let_(last, int, self.minus_one(length))], found);
                return self.on_json(je, "Array", Some((xs, xs_ty)), found, none);
            }
            Desc::Tuple(es) => (
                false,
                es.as_slice().iter().map(|e| (String::new(), *e)).collect(),
            ),
            Desc::Struct { record, fields, .. } => (
                *record,
                fields.iter().map(|f| (f.name.clone(), f.ty)).collect(),
            ),
            Desc::Enum { variants, .. } => {
                let pair_ty = Ty::tuple([str_ty, json]);
                let entries_ty = Ty::array(pair_ty);
                let es = frame.local("es", &entries_ty);
                let pair = frame.local("pair", &pair_ty);
                let pair_e = self.local_expr(pair, &pair_ty);
                let name = self.project(pair_e.clone(), MEMBER_NAME, true, str_ty);
                let inner = self.project(pair_e, MEMBER_VALUE, true, json);
                let mut arms = Vec::new();
                for v in variants.iter() {
                    let parts: Vec<(String, usize)> =
                        v.fields.iter().map(|f| (f.name.clone(), f.ty)).collect();
                    if !parts.iter().any(|(_, d)| self.reaches(*d, target)) {
                        continue;
                    }
                    let at = self.path(pe.clone(), &format!(".{}", v.name))?;
                    let then = self.next_in(v.record, &parts, target, inner.clone(), at, frame)?;
                    let pat = Pattern {
                        kind: PatKind::Str(Name::new(&v.name)),
                        ty: str_ty,
                        span: Span::NONE,
                    };
                    arms.push(self.arm(pat, then));
                }
                arms.push(self.arm(self.wild(&str_ty), none.clone()));
                let by_name = self.match_(name, arms, opt);
                let es_e = self.local_expr(es, &entries_ty);
                let first =
                    self.on_index_of(es_e, self.int_lit(0), pair, pair_ty, by_name, none.clone())?;
                return self.on_json(je, "Object", Some((es, entries_ty)), first, none);
            }
            _ => return Some(none),
        };
        self.next_in(record, &parts, target, je, pe, frame)
    }

    /// [`Generator::next_level`] at `j`, a `desc` at path `p`: the level
    /// itself where `desc` is `target`.
    fn next_at(
        &mut self,
        desc: usize,
        target: usize,
        j: Expr,
        p: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let json = self.json_ty();
        if desc == target {
            let opt = self.option_of(self.level_ty())?;
            let here = Expr::new(ExprKind::Tuple(vec![j, p]), self.level_ty(), Span::NONE);
            return self.enum_lit(&opt, OPTION_SOME, vec![here]);
        }
        let (jl, pl) = (frame.local("j", &json), frame.local("p", &self.path_ty()));
        let stmts = vec![self.let_(jl, json, j), self.let_(pl, self.path_ty(), p)];
        let next = self.next_level(desc, target, jl, pl, frame)?;
        Some(self.block(stmts, next))
    }

    /// [`Generator::next_level`] through an object of these named parts where
    /// `record`, and an array of them otherwise, at the last that reaches
    /// `target`.
    fn next_in(
        &mut self,
        record: bool,
        parts: &[(String, usize)],
        target: usize,
        j: Expr,
        p: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let (json, str_ty) = (self.json_ty(), self.str_ty());
        let opt = self.option_of(self.level_ty())?;
        let none = self.enum_lit(&opt, OPTION_NONE, Vec::new())?;
        let k = parts.iter().rposition(|(_, d)| self.reaches(*d, target))?;
        let (name, d) = parts.get(k)?;
        let pl = frame.local("p", &self.path_ty());
        let pe = self.local_expr(pl, &self.path_ty());
        let found = if record {
            let pair_ty = Ty::tuple([str_ty, json]);
            let entries_ty = Ty::array(pair_ty);
            let es = frame.local("es", &entries_ty);
            let member = self.helper(Helper::Member)?;
            let args = vec![
                self.local_expr(es, &entries_ty),
                self.str_lit(name),
                pe.clone(),
                self.int_lit(0),
            ];
            let got = self.call(member, args, self.decoded(&json)?);
            let m = frame.local("m", &json);
            let at = self.path(pe, &format!(".{name}"))?;
            let then = self.next_at(*d, target, self.local_expr(m, &json), at, frame)?;
            let result = got.ty;
            let ok = self.variant_pattern(&result, RESULT_OK, &[(FieldId::FIRST, m, json)])?;
            let arms = vec![
                self.arm(ok, then),
                self.arm(self.wild(&result), none.clone()),
            ];
            let found = self.match_(got, arms, opt);
            self.on_json(j, "Object", Some((es, entries_ty)), found, none)?
        } else {
            let xs_ty = Ty::array(json);
            let xs = frame.local("xs", &xs_ty);
            let e = frame.local("e", &json);
            let at = self.path(pe, &format!("[{k}]"))?;
            let then = self.next_at(*d, target, self.local_expr(e, &json), at, frame)?;
            let xse = self.local_expr(xs, &xs_ty);
            let found = self.on_index_of(xse, self.int_lit(k), e, json, then, none.clone())?;
            self.on_json(j, "Array", Some((xs, xs_ty)), found, none)?
        };
        Some(self.block(vec![self.let_(pl, self.path_ty(), p)], found))
    }

    /// An enum, externally tagged: a variant with no fields is its name, and
    /// one with fields is `{"Name": payload}`.
    fn decode_enum(
        &mut self,
        ty: &Ty,
        variants: &Dense<VariantId, DescVariant>,
        je: Expr,
        pe: Expr,
        frame: &mut Frame,
        hole: Option<&Hole>,
    ) -> Option<Expr> {
        let str_ty = self.str_ty();
        let json = self.json_ty();
        let ret = self.decoded(ty)?;
        let named_pat = |name: &str| Pattern {
            kind: PatKind::Str(Name::new(name)),
            ty: str_ty,
            span: Span::NONE,
        };

        // A bare name.
        let s = frame.local("s", &str_ty);
        let se = self.local_expr(s, &str_ty);
        let mut arms = Vec::new();
        for (vi, v) in variants.entries() {
            let body = if v.fields.is_empty() {
                self.ok(ty, self.enum_lit(ty, vi, Vec::new())?)?
            } else {
                let wanted = format!("an object naming {}'s fields", v.name);
                self.wrong(ty, pe.clone(), &wanted, je.clone())?
            };
            arms.push(self.arm(named_pat(&v.name), body));
        }
        let unknown = self.unknown(ty, pe.clone(), se.clone())?;
        arms.push(self.arm(self.wild(&str_ty), unknown));
        let bare = self.match_(se, arms, ret);

        // `{"Name": payload}`.
        let pair_ty = Ty::tuple([str_ty, json]);
        let entries_ty = Ty::array(pair_ty);
        let es = frame.local("es", &entries_ty);
        let pair = frame.local("pair", &pair_ty);
        let name = frame.local("name", &str_ty);
        let inner = frame.local("inner", &json);
        let pair_e = self.local_expr(pair, &pair_ty);
        let name_e = self.local_expr(name, &str_ty);
        let inner_e = self.local_expr(inner, &json);
        let mut arms = Vec::new();
        for (vi, v) in variants.entries() {
            let body = if v.fields.is_empty() {
                self.wrong(
                    ty,
                    pe.clone(),
                    &format!("the string {}", v.name),
                    je.clone(),
                )?
            } else {
                let q = frame.local("q", &self.path_ty());
                let qe = self.local_expr(q, &self.path_ty());
                let build = Build::Variant(*ty, vi);
                let payload = if v.record {
                    let members: Vec<(String, usize)> =
                        v.fields.iter().map(|f| (f.name.clone(), f.ty)).collect();
                    self.decode_object(ty, inner_e.clone(), qe, &members, build, frame, hole)?
                } else {
                    let items: Vec<usize> = v.fields.iter().map(|f| f.ty).collect();
                    self.decode_array(ty, inner_e.clone(), qe, &items, build, frame, hole)?
                };
                let at = self.path(pe.clone(), &format!(".{}", v.name))?;
                self.block(vec![self.let_(q, self.path_ty(), at)], payload)
            };
            arms.push(self.arm(named_pat(&v.name), body));
        }
        let unknown = self.unknown(ty, pe.clone(), name_e.clone())?;
        arms.push(self.arm(self.wild(&str_ty), unknown));
        let by_name = self.match_(name_e, arms, ret);
        let one = self.block(
            vec![
                self.let_(
                    name,
                    str_ty,
                    self.project(pair_e.clone(), MEMBER_NAME, true, str_ty),
                ),
                self.let_(inner, json, self.project(pair_e, MEMBER_VALUE, true, json)),
            ],
            by_name,
        );
        let single = Pattern {
            kind: PatKind::Array {
                elem: pair_ty,
                elems: vec![self.binding(pair, pair_ty)],
                rest: typed::ArrayRest::None,
            },
            ty: entries_ty,
            span: Span::NONE,
        };
        let wanted = "an object with one member, naming the variant";
        let many = self.wrong(ty, pe.clone(), wanted, je.clone())?;
        let tagged = self.match_(
            self.local_expr(es, &entries_ty),
            vec![
                self.arm(single, one),
                self.arm(self.wild(&entries_ty), many),
            ],
            ret,
        );

        let neither = self.wrong(ty, pe, "a string or an object", je.clone())?;
        let object = self.on_json(
            je.clone(),
            "Object",
            Some((es, entries_ty)),
            tagged,
            neither,
        )?;
        self.on_json(je, "Str", Some((s, str_ty)), bare, object)
    }

    /// A function every decoder shares, minted on first use.
    fn helper(&mut self, which: Helper) -> Option<FuncIdx> {
        if let Some(f) = self.helpers.get(&which) {
            return Some(*f);
        }
        let json = self.json_ty();
        let str_ty = self.str_ty();
        let error = self.error_ty();
        let mut frame = Frame::new();
        let (name, body) = match which {
            Helper::Found => {
                let j = frame.param("j", &json);
                let mut arms = Vec::new();
                for (variant, said) in [
                    ("Null", "null"),
                    ("Bool", "a boolean"),
                    ("Num", "a number"),
                    ("Str", "a string"),
                    ("Array", "an array"),
                ] {
                    let pat = self.tag_pattern(&json, self.env.json_variant(variant)?)?;
                    arms.push(self.arm(pat, self.str_lit(said)));
                }
                arms.push(self.arm(self.wild(&json), self.str_lit("an object")));
                (
                    "$derive$found",
                    self.match_(self.local_expr(j, &json), arms, str_ty),
                )
            }
            Helper::Wrong => {
                let found = self.helper(Helper::Found)?;
                let p = frame.param("p", &self.path_ty());
                let wanted = frame.param("wanted", &str_ty);
                let j = frame.param("j", &json);
                let said = self.call(found, vec![self.local_expr(j, &json)], str_ty);
                let args = vec![
                    self.text(self.local_expr(p, &self.path_ty()))?,
                    self.local_expr(wanted, &str_ty),
                    said,
                ];
                (
                    "$derive$wrong",
                    self.enum_lit(&error, DECODE_WRONG_TYPE, args)?,
                )
            }
            Helper::Member => {
                let ret = self.decoded(&json)?;
                let int = self.prim_ty(Prim::I64);
                let pair_ty = Ty::tuple([str_ty, json]);
                let entries_ty = Ty::array(pair_ty);
                let es = frame.param("es", &entries_ty);
                let key = frame.param("key", &str_ty);
                let p = frame.param("p", &self.path_ty());
                let i = frame.param("i", &int);
                let ese = self.local_expr(es, &entries_ty);
                let keye = self.local_expr(key, &str_ty);
                let pe = self.local_expr(p, &self.path_ty());
                let ie = self.local_expr(i, &int);
                let at = self.index(ese.clone(), ie.clone(), pair_ty)?;
                let opt = at.ty;
                let pair = frame.local("pair", &pair_ty);
                let pair_e = self.local_expr(pair, &pair_ty);
                let some =
                    self.variant_pattern(&opt, OPTION_SOME, &[(FieldId::FIRST, pair, pair_ty)])?;
                let k = self.project(pair_e.clone(), MEMBER_NAME, true, str_ty);
                let same = self.prim_test(PrimOp::Eq, Prim::Str, k, keye.clone());
                let here = self.ok(&json, self.project(pair_e, MEMBER_VALUE, true, json))?;
                let args = vec![ese, keye.clone(), pe.clone(), self.plus_one(ie)];
                let again = Expr::new(
                    ExprKind::Continue {
                        func: None,
                        entry: 0,
                        args,
                    },
                    ret,
                    Span::NONE,
                );
                let step = self.choose(same, here, again, ret);
                let at_path = self.text(pe)?;
                let at_path = self.template_of(vec![
                    Part::Str(at_path),
                    Part::Text(".".into()),
                    Part::Str(keye),
                ]);
                let missing = self.enum_lit(&error, DECODE_MISSING, vec![at_path])?;
                let none = self.fail(&json, missing)?;
                let arms = vec![self.arm(some, step), self.arm(self.wild(&opt), none)];
                let body = self.match_(at, arms, ret);
                let looped = Expr::new(
                    ExprKind::Loop {
                        entries: vec![body],
                    },
                    ret,
                    Span::NONE,
                );
                ("$derive$member", looped)
            }
            Helper::Text => {
                let strs = Ty::array(str_ty);
                let path = self.path_ty();
                let p = frame.param("p", &path);
                let acc = frame.param("acc", &strs);
                let (pe, acce) = (self.local_expr(p, &path), self.local_expr(acc, &strs));
                let unit = || Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
                let pair_ty = Ty::tuple([str_ty, json]);
                let (m, q) = (frame.local("m", &pair_ty), frame.local("q", &path));
                let parts = frame.local("parts", &strs);
                let parts_e = self.local_expr(parts, &strs);
                let me = self.local_expr(m, &pair_ty);
                let suffix = self.project(me.clone(), MEMBER_NAME, true, str_ty);
                let pushed = self.rt("list.push", vec![acce.clone(), unit(), suffix], strs);
                let parent = self.project(me, MEMBER_VALUE, true, json);
                let again = Expr::new(
                    ExprKind::Continue {
                        func: None,
                        entry: 0,
                        args: vec![self.local_expr(q, &path), parts_e.clone()],
                    },
                    str_ty,
                    Span::NONE,
                );
                let first = self.rt("list.reverse", vec![parts_e, unit()], strs);
                let written = self.rt("list.join", vec![first, unit(), self.str_lit("")], str_ty);
                let step = self.on_json(parent, "Object", Some((q, path)), again, written)?;
                let step = self.block(vec![self.let_(parts, strs, pushed)], step);
                let empty = self.str_lit("");
                let body = self.on_index_of(pe, self.int_lit(0), m, pair_ty, step, empty)?;
                let looped = Expr::new(
                    ExprKind::Loop {
                        entries: vec![body],
                    },
                    str_ty,
                    Span::NONE,
                );
                ("$derive$text", looped)
            }
            Helper::At => {
                let path = self.path_ty();
                let p = frame.param("p", &path);
                let suffix = frame.param("suffix", &str_ty);
                let parent = self.enum_lit(
                    &json,
                    self.env.json_variant("Object")?,
                    vec![self.local_expr(p, &path)],
                )?;
                (
                    "$derive$at",
                    self.member(self.local_expr(suffix, &str_ty), parent),
                )
            }
        };
        let ret = body.ty;
        let f = self.mint(name, frame, body, ret);
        self.helpers.insert(which, f);
        Some(f)
    }

    /// A call to the runtime operation `key`, through a function of its own.
    ///
    /// A function rather than an `ExprKind::Intrinsic`, because both backends
    /// build a `number.*` conversion as a function's whole body and nowhere
    /// else, and because `middle::rc` reads how `list.push` treats its
    /// receiver off the function.
    fn rt(&mut self, key: &str, args: Vec<Expr>, ret: Ty) -> Expr {
        let types = (key.to_string(), args.iter().map(|a| a.ty).collect(), ret);
        if let Some(f) = self.runtime.get(&types) {
            return self.call(*f, args, ret);
        }
        let mut frame = Frame::new();
        for (i, a) in args.iter().enumerate() {
            frame.param(&format!("p{i}"), &a.ty);
        }
        let symbol = format!(
            "$derive$rt${}${}",
            key.replace('.', "$"),
            self.runtime.len()
        );
        let f = self.funcs.push(Func {
            symbol: symbol.clone(),
            debug_name: symbol,
            params: frame.params,
            locals: frame.locals,
            kind: FuncKind::Intrinsic(key.to_string()),
            ret,
            desc: None,
            env: false,
            span: Span::NONE,
        });
        self.runtime.insert(types, f);
        self.call(f, args, ret)
    }

    /// Adds a finished function. Unqualified, so it lands in the root codegen
    /// unit with the joiners.
    fn mint(&mut self, name: &str, frame: Frame, body: Expr, ret: Ty) -> FuncIdx {
        self.mint_as(name.to_string(), name.to_string(), frame, body, ret)
    }

    /// [`Generator::mint`], with a debug name of its own.
    fn mint_as(
        &mut self,
        symbol: String,
        debug_name: String,
        frame: Frame,
        body: Expr,
        ret: Ty,
    ) -> FuncIdx {
        if crate::profile::enabled() {
            crate::profile::work(crate::profile::Work::DeriveNodesBuilt, nodes(&body));
        }
        self.funcs.push(Func {
            symbol,
            debug_name,
            params: frame.params,
            locals: frame.locals,
            kind: FuncKind::Body(body),
            ret,
            desc: None,
            env: false,
            span: Span::NONE,
        })
    }

    // -- hashing ------------------------------------------------------------

    fn hash_ty(&self) -> Ty {
        self.result_ty(Op::Hash)
    }

    fn hash_int(&self, v: u128) -> Expr {
        Expr::new(
            ExprKind::Int(typed::Magnitude::new(v), false),
            self.hash_ty(),
            Span::NONE,
        )
    }

    /// `$mix(h, n)` on a number the shape itself supplies — a field count or a
    /// tag. Goes through the same primitive intrinsic as a hashed value, at the
    /// accumulator's own type.
    fn mix(&self, h: Expr, n: u128) -> Expr {
        let ty = self.hash_ty();
        self.intrinsic("derivePrimHash", vec![ty], vec![h, self.hash_int(n)], ty)
    }

    fn hash(&mut self, desc: usize, h: Expr, x: Expr, frame: &mut Frame) -> Option<Expr> {
        let acc = self.hash_ty();
        let descs = std::rc::Rc::clone(&self.descs);
        match descs.get(desc)? {
            Desc::Prim(_) => {
                let ty = self.ty_of(desc);
                Some(self.intrinsic("derivePrimHash", vec![ty], vec![h, x], acc))
            }
            // The word, hashed as a primitive of its width hashes.
            Desc::Flags { prim, .. } => {
                let ty = self.prim_ty(*prim);
                Some(self.intrinsic("derivePrimHash", vec![ty], vec![h, x], acc))
            }
            // `$hashInto` sees `()` as the number zero, and this is what keeps
            // the two backends' `hash()` the same number.
            Desc::Unit => Some(self.mix(h, 0)),
            Desc::Struct { fields, .. } => {
                let parts: Vec<(FieldId, usize)> = fields
                    .entries()
                    .filter(|(_, f)| !f.ghost)
                    .map(|(i, f)| (i, f.ty))
                    .collect();
                self.hash_fields(&parts, h, x, false, frame)
            }
            Desc::Tuple(es) => {
                let parts: Vec<(FieldId, usize)> = es.entries().map(|(i, d)| (i, *d)).collect();
                self.hash_fields(&parts, h, x, true, frame)
            }
            Desc::Array(elem) => {
                let elem_ty = self.ty_of(*elem);
                let f = self.request(Op::Hash, *elem)?;
                let ptr = self.fn_ref(f, vec![acc, elem_ty], acc);
                Some(self.intrinsic("deriveArrayHash", vec![elem_ty], vec![h, x, ptr], acc))
            }
            Desc::Option(inner) => self.hash_option(desc, *inner, h, x, frame),
            Desc::Enum { variants, .. } => {
                let ty = self.ty_of(desc);
                let payloads = variants.iter().any(|v| !v.fields.is_empty());
                let mut arms: Vec<Arm> = Vec::new();
                for (vi, v) in variants.entries() {
                    let payload = self.payload(&ty, vi, v, std::slice::from_ref(&x), frame)?;
                    // A payload-carrying enum is an array of tag and payload in
                    // JavaScript, so its length is mixed first and its tag
                    // second. A payloadless one is the tag itself.
                    let mut cur = if payloads {
                        let len = 1 + v.fields.len();
                        let with_len = self.mix(h.clone(), len as u128);
                        self.mix(with_len, vi.index() as u128)
                    } else {
                        self.mix(h.clone(), vi.index() as u128)
                    };
                    // Fields read where they're hashed are hashed into the
                    // accumulator a `let` holds, which `other` can then be.
                    let mut stmts = Vec::new();
                    for run in payload.runs() {
                        if payload.bound.is_none() {
                            let prev = frame.local("h", &acc);
                            stmts.push(typed::Stmt::Let {
                                pattern: Pattern {
                                    kind: PatKind::Bind {
                                        local: prev,
                                        sub: None,
                                    },
                                    ty: acc,
                                    span: Span::NONE,
                                },
                                value: cur,
                                span: Span::NONE,
                            });
                            cur = self.local_expr(prev, &acc);
                        }
                        let descs = payload.fields.get(run.clone())?.to_vec();
                        let from = cur.clone();
                        cur = self.read(&payload, run, frame, cur, |g, frame, values| {
                            let mut cur = from;
                            for ((_, d, _), xs) in descs.iter().zip(values) {
                                cur = g.hash_in(*d, cur, one(&xs)?, frame)?;
                            }
                            Some(cur)
                        })?;
                    }
                    if !stmts.is_empty() {
                        cur = Expr::new(
                            ExprKind::Block {
                                stmts,
                                tail: Some(Box::new(cur)),
                            },
                            acc,
                            Span::NONE,
                        );
                    }
                    let pat = payload.patterns.into_iter().next()?;
                    arms.push(self.arm(pat, cur));
                }
                Some(self.match_(x, arms, acc))
            }
            // An `IndexSet` compares and hashes through the `Equal` and `Hash` it
            // writes by hand, and has no `Ordered`.
            Desc::Members { .. } | Desc::Opaque(_) => None,
        }
    }

    /// An `Option`: `.None` mixes 0, and `.Some(v)` mixes 1 and then hashes
    /// `v`, so `.None` and `.Some(0)` differ, and so do `.Some(.None)` and
    /// `.Some(.Some(1))`. `runtime.js`'s `$hashd` is the same walk.
    fn hash_option(
        &mut self,
        desc: usize,
        inner: usize,
        h: Expr,
        x: Expr,
        frame: &mut Frame,
    ) -> Option<Expr> {
        let ty = self.ty_of(desc);
        let inner_ty = self.ty_of(inner);
        let v = frame.local("v", &inner_ty);
        let some = self.variant_pattern(&ty, OPTION_SOME, &[(FieldId::FIRST, v, inner_ty)])?;
        let value = self.local_expr(v, &inner_ty);
        let tagged = self.mix(h.clone(), 1);
        let body = self.hash_in(inner, tagged, value, frame)?;
        Some(self.match_(
            x,
            vec![
                self.arm(some, body),
                self.arm(self.wild(&ty), self.mix(h, 0)),
            ],
            self.hash_ty(),
        ))
    }

    fn hash_fields(
        &mut self,
        fields: &[(FieldId, usize)],
        h: Expr,
        x: Expr,
        tuple: bool,
        frame: &mut Frame,
    ) -> Option<Expr> {
        // `$hashInto` mixes an array's length before its elements, and a struct
        // is an array there.
        let mut cur = self.mix(h, fields.len() as u128);
        for (i, d) in fields {
            let fty = self.ty_of(*d);
            let proj = self.project(x.clone(), *i, tuple, fty);
            cur = self.hash_in(*d, cur, proj, frame)?;
        }
        Some(cur)
    }

    /// [`Generator::at_hash`], with an `Option` that can hold the type around
    /// it written out in place: the walk then calls the type's own hash in
    /// tail position, which `middle::tail_calls` makes a loop, rather than
    /// the `Option`'s, whose parameters it can't share. The accumulator is
    /// named first, since both arms read it.
    fn hash_in(&mut self, desc: usize, h: Expr, x: Expr, frame: &mut Frame) -> Option<Expr> {
        let inner = match self.desc(desc) {
            Some(Desc::Option(inner)) => *inner,
            Some(Desc::Array(_)) => return self.walk_at(Op::Hash, desc, vec![h, x], frame),
            _ => return self.at_hash(desc, h, x),
        };
        if !self.recursive(desc) {
            return self.at_hash(desc, h, x);
        }
        let acc = self.hash_ty();
        let prev = frame.local("h", &acc);
        let named = self.local_expr(prev, &acc);
        let body = self.hash_option(desc, inner, named, x, frame)?;
        Some(self.block(vec![self.let_(prev, acc, h)], body))
    }

    /// [`Generator::at`], with a list whose elements can hold the type around
    /// it written out in place, so that a deep value is compared and hashed
    /// in constant stack: every element but the last goes through
    /// [`Generator::list_init`]'s loop, and the last one through a call in
    /// tail position, which `middle::tail_calls` makes a loop when the
    /// element is the type being walked.
    ///
    /// Equality and ordering read the lengths first. Lists of two lengths
    /// are ordered by `deriveArrayCompare`, since the last element is then
    /// not the last thing compared.
    fn walk_at(&mut self, op: Op, desc: usize, args: Vec<Expr>, frame: &mut Frame) -> Option<Expr> {
        let elem = match self.desc(desc) {
            Some(Desc::Array(elem)) => *elem,
            _ => return self.at(op, desc, args),
        };
        if !self.recursive(desc) {
            return self.at(op, desc, args);
        }
        let int = self.prim_ty(Prim::I64);
        let list_ty = self.ty_of(desc);
        let ret = self.result_ty(op);
        let mut stmts = Vec::new();
        let mut name = |g: &mut Generator, e: Expr, ty: Ty, what: &str| {
            if Generator::duplicable(&e) {
                return e;
            }
            let l = frame.local(what, &ty);
            stmts.push(g.let_(l, ty, e));
            g.local_expr(l, &ty)
        };
        let mut args = args.into_iter();
        let (first, second) = (args.next()?, args.next()?);
        let body = if op == Op::Hash {
            let h = first;
            let xs = name(self, second, list_ty, "xs");
            let length = self.rt("list.length", vec![xs.clone()], int);
            let n = name(self, length, int, "n");
            let sized = self.intrinsic("derivePrimHash", vec![int], vec![h, n.clone()], ret);
            let init = self.list_init(op, elem)?;
            let last = self.minus_one(n);
            let walked = self.call(
                init,
                vec![sized, xs.clone(), self.int_lit(0), last.clone()],
                ret,
            );
            let hh = name(self, walked, ret, "h");
            let x = frame.local("x", &self.ty_of(elem));
            let tail = self.at_hash(elem, hh.clone(), self.local_expr(x, &self.ty_of(elem)))?;
            self.on_index(xs, last, x, elem, tail, hh)?
        } else {
            let xs = name(self, first, list_ty, "xs");
            let ys = name(self, second, list_ty, "ys");
            let lx = self.rt("list.length", vec![xs.clone()], int);
            let lx = name(self, lx, int, "n");
            let ly = self.rt("list.length", vec![ys.clone()], int);
            let ly = name(self, ly, int, "m");
            let same_length = self.prim_test(PrimOp::Eq, Prim::I64, lx.clone(), ly);
            let init = self.list_init(op, elem)?;
            let last = self.minus_one(lx);
            let walked = self.call(
                init,
                vec![xs.clone(), ys.clone(), self.int_lit(0), last.clone()],
                ret,
            );
            let elem_ty = self.ty_of(elem);
            let (x, y) = (frame.local("x", &elem_ty), frame.local("y", &elem_ty));
            let pair = vec![self.local_expr(x, &elem_ty), self.local_expr(y, &elem_ty)];
            let tail = self.at(op, elem, pair)?;
            let (done, other) = if op == Op::Eq {
                let t = Expr::new(ExprKind::Bool(true), ret, Span::NONE);
                (t, Expr::new(ExprKind::Bool(false), ret, Span::NONE))
            } else {
                let f = self.request(op, elem)?;
                let ptr = self.fn_ref(f, vec![elem_ty, elem_ty], ret);
                let whole = self.intrinsic(
                    "deriveArrayCompare",
                    vec![elem_ty],
                    vec![xs.clone(), ys.clone(), ptr],
                    ret,
                );
                (self.order_lit(ORDER_EQUAL)?, whole)
            };
            let inner = self.on_index(ys, last.clone(), y, elem, tail, done.clone())?;
            let outer = self.on_index(xs, last, x, elem, inner, done)?;
            let rest = if op == Op::Eq {
                self.then_eq(walked, Some(outer))
            } else {
                self.then_compare(walked, Some(outer), frame)?
            };
            self.choose(same_length, rest, other, ret)
        };
        // A list's length is always named, so there is a statement.
        Some(self.block(stmts, body))
    }

    /// `match xs[i] { .Some(x) => then, _ => otherwise }`, with `x` an
    /// element of the type `elem` describes.
    fn on_index(
        &self,
        xs: Expr,
        i: Expr,
        x: LocalId,
        elem: usize,
        then: Expr,
        otherwise: Expr,
    ) -> Option<Expr> {
        self.on_index_of(xs, i, x, self.ty_of(elem), then, otherwise)
    }

    /// [`Generator::on_index`], by the element's type.
    fn on_index_of(
        &self,
        xs: Expr,
        i: Expr,
        x: LocalId,
        elem_ty: Ty,
        then: Expr,
        otherwise: Expr,
    ) -> Option<Expr> {
        let at = self.index(xs, i, elem_ty)?;
        let opt = at.ty;
        let some = self.variant_pattern(&opt, OPTION_SOME, &[(FieldId::FIRST, x, elem_ty)])?;
        let ty = then.ty;
        Some(self.match_(
            at,
            vec![self.arm(some, then), self.arm(self.wild(&opt), otherwise)],
            ty,
        ))
    }

    fn minus_one(&self, n: Expr) -> Expr {
        let int = self.prim_ty(Prim::I64);
        Expr::new(
            ExprKind::Prim {
                op: PrimOp::Sub,
                prim: Prim::I64,
                args: Box::new([n, self.int_lit(1)]),
            },
            int,
            Span::NONE,
        )
    }

    /// The loop over a list's elements from `i` up to, not including, `k`,
    /// for [`Generator::walk_at`]: `eqi(xs, ys, i, k): Bool` and
    /// `cmpi(xs, ys, i, k): Order` stop at the first difference,
    /// `hashi(h, xs, i, k): U64` mixes each element into `h`, and
    /// `showi(acc, xs, i, k): Str` appends each element and `, `, each by the
    /// element's worker ([`Generator::list_into`]). Minted once per
    /// operation and element, written as the loop `middle::tail_calls` makes.
    fn list_init(&mut self, op: Op, elem: usize) -> Option<FuncIdx> {
        if let Some(f) = self.inits.get(&(op, elem)) {
            return Some(*f);
        }
        let elem_ty = self.ty_of(elem);
        let list_ty = Ty::array(elem_ty);
        let int = self.prim_ty(Prim::I64);
        let ret = if op == Op::ToJson {
            self.json_array_ty()
        } else {
            self.result_ty(op)
        };
        let mut frame = Frame::new();
        let accumulates = matches!(op, Op::Hash | Op::Show | Op::ToJson);
        let first = match op {
            Op::Hash => frame.param("h", &ret),
            _ if accumulates => frame.param("acc", &ret),
            _ => frame.param("xs", &list_ty),
        };
        let second = frame.param(if accumulates { "xs" } else { "ys" }, &list_ty);
        let i = frame.param("i", &int);
        let k = frame.param("k", &int);
        let (ie, ke) = (self.local_expr(i, &int), self.local_expr(k, &int));
        let again = |g: &Generator, a: Expr, b: Expr| {
            Expr::new(
                ExprKind::Continue {
                    func: None,
                    entry: 0,
                    args: vec![a, b, g.plus_one(ie.clone()), ke.clone()],
                },
                ret,
                Span::NONE,
            )
        };
        let x = frame.local("x", &elem_ty);
        let xe = self.local_expr(x, &elem_ty);
        let (done, step) = if accumulates {
            let h = self.local_expr(first, &ret);
            let xs = self.local_expr(second, &list_ty);
            let mixed = if op == Op::Hash {
                self.at_hash(elem, h.clone(), xe)?
            } else if op == Op::ToJson {
                let j = self.at(Op::ToJson, elem, vec![xe])?;
                let unit = Expr::new(ExprKind::Unit, Ty::UNIT, Span::NONE);
                self.rt("list.push", vec![h.clone(), unit, j], ret)
            } else {
                let f = self.worker(Op::Show, elem)?;
                let none = self.closers();
                let shown = self.call(f, vec![h.clone(), xe, none], ret);
                let comma = self.str_lit(", ");
                let f = self.concat();
                self.call(f, vec![shown, comma], ret)
            };
            let step = again(self, mixed, xs.clone());
            (h.clone(), self.on_index(xs, ie.clone(), x, elem, step, h)?)
        } else {
            let xs = self.local_expr(first, &list_ty);
            let ys = self.local_expr(second, &list_ty);
            let y = frame.local("y", &elem_ty);
            let one = self.at(op, elem, vec![xe, self.local_expr(y, &elem_ty)])?;
            let rest = again(self, xs.clone(), ys.clone());
            let (both, done) = if op == Op::Eq {
                let t = Expr::new(ExprKind::Bool(true), ret, Span::NONE);
                (self.then_eq(one, Some(rest)), t)
            } else {
                (
                    self.then_compare(one, Some(rest), &mut frame)?,
                    self.order_lit(ORDER_EQUAL)?,
                )
            };
            let inner = self.on_index(ys, ie.clone(), y, elem, both, done.clone())?;
            (
                done.clone(),
                self.on_index(xs, ie.clone(), x, elem, inner, done)?,
            )
        };
        let stop = self.prim_test(PrimOp::Ge, Prim::I64, ie, ke);
        let body = self.choose(stop, done, step, ret);
        let body = Expr::new(
            ExprKind::Loop {
                entries: vec![body],
            },
            ret,
            Span::NONE,
        );
        let name = format!(
            "$derive${}i${}",
            op.tag(),
            short_hash(&self.shape_key(op, elem))
        );
        let f = self.mint(&name, frame, body, ret);
        self.inits.insert((op, elem), f);
        Some(f)
    }

    fn at_hash(&mut self, desc: usize, h: Expr, x: Expr) -> Option<Expr> {
        self.at(Op::Hash, desc, vec![h, x])
    }

    // -- inlining or calling ------------------------------------------------

    /// The operation at one descriptor over the given arguments: inlined where
    /// that costs nothing, and a call to the generated function otherwise.
    ///
    /// Inlining is only allowed where every argument is used at most once, or
    /// is cheap to write twice — a primitive comparison writes both of its
    /// operands twice, so at a call site whose operand is a call it becomes a
    /// function instead.
    fn at(&mut self, op: Op, desc: usize, args: Vec<Expr>) -> Option<Expr> {
        // A `Flags` word compares and hashes as a primitive does.
        let prim = match self.desc(desc) {
            Some(Desc::Prim(_)) => true,
            Some(Desc::Flags { .. }) => !op.reads_names(),
            _ => false,
        };
        let unit = matches!(self.desc(desc), Some(Desc::Unit));
        // A leaf expansion may write an operand twice (`a < b`, then `a > b`)
        // or not at all (`()` is equal to `()`). A primitive's writes each
        // exactly once and can't fail, so it takes the operands themselves.
        // Copying them copied a hash's accumulator at every field, which made a
        // wide struct's hash `n²`.
        if prim && op != Op::Compare {
            return self.leaf(op, desc, args);
        }
        // `()`'s hash writes the accumulator once and the value not at all, so
        // it takes any operands too, rather than a call per `()` field.
        if unit && op == Op::Hash {
            return self.leaf(op, desc, args);
        }
        // Otherwise it's inlined only over operands that may be written any
        // number of times, which are cheap to copy. Every operand the walk
        // hands a primitive or `()` here is one: a parameter, a local a
        // pattern bound, or a field of one.
        if prim || unit {
            crate::diagnostics::invariant(
                args.iter().all(Generator::duplicable),
                "a leaf's operands are locals or fields of one",
            );
            if crate::profile::enabled() {
                let copied = args.iter().map(nodes).sum();
                crate::profile::work(crate::profile::Work::DeriveNodesBuilt, copied);
            }
            return self.leaf(op, desc, args);
        }
        let f = self.request(op, desc)?;
        let ret = self.result_ty(op);
        Some(self.call(f, args, ret))
    }

    /// The operation at a primitive or `()`, written out.
    fn leaf(&mut self, op: Op, desc: usize, args: Vec<Expr>) -> Option<Expr> {
        let mut frame = Frame::new();
        let mut args = args.into_iter();
        let built = match op {
            Op::Eq => {
                let (a, b) = (args.next()?, args.next()?);
                self.eq(desc, a, b, &mut frame)
            }
            Op::Compare => {
                let (a, b) = (args.next()?, args.next()?);
                self.compare(desc, a, b, &mut frame)
            }
            Op::Show => self.show(desc, None, args.next()?, &mut frame),
            Op::ToJson => self.json_of(desc, args.next()?, &mut frame, None),
            Op::Hash => {
                let (h, x) = (args.next()?, args.next()?);
                self.hash(desc, h, x, &mut frame)
            }
            // A decoder binds the payload it reads, so it is never a leaf.
            Op::FromJson => None,
        };
        // A leaf at a primitive or `()` binds nothing, so the frame stays empty.
        built
    }
}

/// How many expression nodes `e` is, itself included.
fn nodes(e: &Expr) -> usize {
    let mut n = 1;
    typed::children(e, &mut |c| n += nodes(c));
    n
}

/// The name of a payload local on one side of a derived function.
fn side_name(side: usize) -> &'static str {
    if side == 0 {
        "x"
    } else {
        "y"
    }
}

fn one(args: &[Expr]) -> Option<Expr> {
    args.first().cloned()
}

/// `Option`'s variants, in declaration order (`core/option`).
const OPTION_SOME: VariantId = VariantId::declared(0);
const OPTION_NONE: VariantId = VariantId::declared(1);

/// `Result`'s variants, in declaration order (`core/result`).
const RESULT_OK: VariantId = VariantId::declared(0);
const RESULT_ERR: VariantId = VariantId::declared(1);

/// `DecodeError`'s variants, in `core/json`'s declaration order, which
/// `runtime.js` hard-codes too.
const DECODE_MISSING: VariantId = VariantId::declared(0);
const DECODE_WRONG_TYPE: VariantId = VariantId::declared(1);
const DECODE_UNKNOWN_VARIANT: VariantId = VariantId::declared(2);

/// The two elements of a `Json.Object` member, `(Str, Json)` in `core/json`.
const MEMBER_NAME: FieldId = FieldId::declared(0);
const MEMBER_VALUE: FieldId = FieldId::declared(1);

/// Where a decoder of a deep value takes the next level from rather than
/// decoding it ([`Generator::decode_worker`]): `r`, an
/// `Option<Result<T, DecodeError>>`, at each `target` the decoder reaches by
/// decoding its last such part in place.
struct Hole {
    target: usize,
    r: Expr,
}

/// What a decoder builds from the parts it decoded.
#[derive(Clone, Copy)]
enum Build {
    Struct(Ty),
    Tuple(Ty),
    Variant(Ty, VariantId),
    /// A `derive Flags` word, packed from its decoded `Bool`s.
    Flags(flags::Word),
}

/// `Order`'s variants, in declaration order (`core/order`).
const ORDER_LESS: VariantId = VariantId::declared(0);
const ORDER_EQUAL: VariantId = VariantId::declared(1);
const ORDER_GREATER: VariantId = VariantId::declared(2);

// ---------------------------------------------------------------------------
// Rewriting the call sites
// ---------------------------------------------------------------------------

/// Replaces every structural intrinsic that has a generated function with a
/// direct call to it, in the `users` [`collect`] found. A generated body holds
/// none.
fn rewrite(
    program: &mut Program,
    users: &[FuncIdx],
    routed: &HashMap<(Op, usize), FuncIdx>,
    hash_ty: &Ty,
    root: Option<&[Expr; 2]>,
    forwards: &HashMap<FuncIdx, Forward>,
) -> crate::hash::Set<FuncIdx> {
    crate::profile::work(crate::profile::Work::BodiesRewrittenForDerives, users.len());
    let mut kept = crate::hash::Set::default();
    for i in users {
        let f = program.funcs.get_mut(*i);
        let mut locals = std::mem::take(&mut f.locals);
        f.body_mut()
            .into_iter()
            .for_each(|b| rewrite_expr(b, routed, hash_ty, forwards, &mut locals, &mut kept));
        f.locals = locals;
    }
    // The descriptors a rewritten program still needs: exactly the ones an
    // intrinsic *function* was handed, since no expression reads one any more.
    for i in program.funcs.ids() {
        let f = program.funcs.get(i);
        let (Some(key), Some(d)) = (f.intrinsic_key().map(str::to_owned), f.desc) else {
            continue;
        };
        if key == JSON_DECODE {
            // `run` asked for a decoder for every descriptor `json.decode`
            // was handed, and it's always there: `FromJson` is only ever
            // derived, and a derive is refused unless every field implements
            // it, so nothing a function or a context type poisons is decoded.
            let decoder = routed
                .get(&(Op::FromJson, d))
                .copied()
                .or_ice("every decoded type has a generated decoder");
            let root = root.or_ice("a decoder is generated only where `core/json` is loaded");
            decoder_body(program.funcs.get_mut(i), decoder, root.clone());
            continue;
        }
        let Some(show) = routed.get(&(Op::Show, d)).copied() else {
            continue;
        };
        reporter_body(program.funcs.get_mut(i), &key, show);
    }
    kept
}

/// Gives `json.decode(ctx, value)` the body `decoder(value, "$")`: the path
/// starts at the document, as `$json_decode`'s does.
fn decoder_body(f: &mut Func, decoder: FuncIdx, [root, suffix]: [Expr; 2]) {
    let value = *f
        .params
        .get(1)
        .or_ice("`json.decode` takes the document second");
    let json = f.locals.get(value).ty;
    let args = vec![
        Expr::new(ExprKind::Local(value), json, Span::NONE),
        root,
        suffix,
    ];
    let call = ExprKind::CallFunc {
        func: decoder,
        args,
    };
    let ret = f.ret;
    f.set_body(Expr::new(call, ret, Span::NONE));
}

/// Gives the test runner's two reporting intrinsics a body that renders their
/// values, where there is a generated `Show` at the type to render them with.
///
/// This is the substitution the module docs name: a descriptor reaches no
/// native artifact, so the descriptor `report` was handed becomes a *call* at
/// the type, and what reaches the runtime is two `Str`s rather than a value and
/// a walk. The bytes are then the program's own — `$show`'s, by way of the
/// `Show` this pass generates — which is what lets one
/// `commands/test.rs::report_failure` state the failure format for both
/// backends instead of each runtime having its own.
///
/// `report` renders **only on the branch that fails**. An assertion that passes
/// is a comparison and a branch, here as on JavaScript, because rendering both
/// sides of every passing assertion in a suite is the cost this shape exists to
/// avoid.
fn reporter_body(f: &mut Func, key: &str, show: FuncIdx) {
    let ty_of = |f: &Func, p: usize| f.params.get(p).map(|l| f.locals.get(*l)).map(|l| l.ty);
    let local = |f: &Func, p: usize| {
        Some(Expr::new(
            ExprKind::Local(*f.params.get(p)?),
            ty_of(f, p)?,
            Span::NONE,
        ))
    };
    // A rendering answers a `Str`, and the one `Str` this function is sure to
    // name is the `kind` it was handed.
    let shown = |f: &Func, p: usize, str_ty: &Ty| {
        Some(Expr::new(
            ExprKind::CallFunc {
                func: show,
                args: vec![local(f, p)?],
            },
            *str_ty,
            Span::NONE,
        ))
    };
    let built = match key {
        // `report(passed, kind, actual, expected)`.
        "testing_assert.report" => (|| {
            let str_ty = ty_of(f, 1)?;
            let fail = Expr::new(
                ExprKind::Intrinsic {
                    name: Name::new(REPORT_SHOWN),
                    targs: Box::default(),
                    args: vec![local(f, 1)?, shown(f, 2, &str_ty)?, shown(f, 3, &str_ty)?],
                },
                f.ret,
                Span::NONE,
            );
            Some(Expr::new(
                ExprKind::If {
                    cond: Box::new(local(f, 0)?),
                    then: Box::new(Expr::new(ExprKind::Unit, f.ret, Span::NONE)),
                    else_: Box::new(fail),
                },
                f.ret,
                Span::NONE,
            ))
        })(),
        // `failExpected(kind, got)`, which answers the bottom type: it is
        // reached only where the test has already failed, so there is no branch
        // and the rendering is unconditional.
        "testing_assert.failExpected" => (|| {
            let str_ty = ty_of(f, 0)?;
            Some(Expr::new(
                ExprKind::Intrinsic {
                    name: Name::new(EXPECTED_SHOWN),
                    targs: Box::default(),
                    args: vec![local(f, 0)?, shown(f, 1, &str_ty)?],
                },
                f.ret,
                Span::NONE,
            ))
        })(),
        _ => None,
    };
    if let Some(body) = built {
        f.set_body(body);
    }
}

/// The key `core/json`'s bodyless `decode` monomorphizes to. Natively this
/// pass gives it a body (`decoder_body`), so no backend emits it.
pub const JSON_DECODE: &str = "json.decode";

/// `report`, with both values rendered: `(kind, actual, expected) -> ()`, and
/// it does not return. Named here because both native backends lower it and
/// neither may spell it differently.
pub const REPORT_SHOWN: &str = "testing_assert.reportShown";

/// `failExpected`, with its one value rendered: `(kind, got) -> R`, and it does
/// not return.
pub const EXPECTED_SHOWN: &str = "testing_assert.failExpectedShown";

/// `kept` gathers each function that only forwards and that a call site still
/// calls, past [`FORWARDS_MAX`] forwards or from inside a [`Shared`] body
/// written out there.
fn rewrite_expr(
    e: &mut Expr,
    routed: &HashMap<(Op, usize), FuncIdx>,
    hash_ty: &Ty,
    forwards: &HashMap<FuncIdx, Forward>,
    locals: &mut typed::Locals,
    kept: &mut crate::hash::Set<FuncIdx>,
) {
    // Children first: an argument may itself be a structural call.
    typed::children_mut(e, &mut |c| {
        rewrite_expr(c, routed, hash_ty, forwards, locals, kept)
    });
    if let Some(test) = tag_test(e) {
        *e = test;
        return;
    }
    let replacement = match &e.kind {
        ExprKind::Intrinsic { name, args, .. } => {
            let op = Op::all().into_iter().find(|o| *name == o.intrinsic());
            match (op, descriptor_arg(args)) {
                (Some(op), Some(d)) => routed.get(&(op, d)).map(|f| {
                    let mut values: Vec<Expr> = args.iter().take(op.values()).cloned().collect();
                    if op == Op::Hash {
                        values.insert(
                            0,
                            Expr::new(
                                ExprKind::Int(typed::Magnitude::new(HASH_SEED), false),
                                *hash_ty,
                                Span::NONE,
                            ),
                        );
                    }
                    ExprKind::CallFunc {
                        func: *f,
                        args: values,
                    }
                }),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(kind) = replacement {
        e.kind = kind;
        expand(e, forwards, locals, true);
        // A body written out here may call its fields' comparisons.
        names(e, kept);
    }
}

/// `x == .Variant`, where the variant carries nothing, as a test of `x`'s
/// tag: `match x { .Variant => true, _ => false }`. Equal values of an enum
/// have the same variant, and a variant without a payload is equal to every
/// value of it, so the tag answers alone. The literal reads nothing, so leaving
/// it unevaluated changes nothing, and `x` is still evaluated once.
///
/// Called, the generated equality was a cross-unit call that walks both
/// operands' payloads; `number.min`'s `a.compare(b) == Order.Greater` was one.
fn tag_test(e: &Expr) -> Option<Expr> {
    let ExprKind::Intrinsic { name, args, .. } = &e.kind else {
        return None;
    };
    if *name != Op::Eq.intrinsic() {
        return None;
    }
    let fieldless = |a: &Expr| match &a.kind {
        ExprKind::EnumLit {
            con, variant, args, ..
        } if args.is_empty() => Some((*con, *variant)),
        _ => None,
    };
    let (value, (con, variant)) = match args.get(..2)? {
        [a, b] => match (fieldless(a), fieldless(b)) {
            (_, Some(lit)) => (a, lit),
            (Some(lit), None) => (b, lit),
            (None, None) => return None,
        },
        _ => return None,
    };
    let bool_ = |v: bool| Expr::new(ExprKind::Bool(v), e.ty, Span::NONE);
    let arm = |kind: PatKind, body: Expr| Arm {
        pattern: Pattern {
            kind,
            ty: value.ty,
            span: Span::NONE,
        },
        guard: None,
        body,
        span: Span::NONE,
    };
    let fields = Vec::new();
    Some(Expr::new(
        ExprKind::Match {
            scrutinee: Box::new(value.clone()),
            arms: vec![
                arm(
                    PatKind::Variant {
                        con,
                        variant,
                        fields,
                    },
                    bool_(true),
                ),
                arm(PatKind::Wild, bool_(false)),
            ],
        },
        e.ty,
        e.span,
    ))
}

// ---------------------------------------------------------------------------
// Writing out a call that only forwards
// ---------------------------------------------------------------------------

/// A generated `Equal` or `Ordered` whose whole body is one operation on a
/// projection of each operand: `a.0 == b.0`, or `str.compare(a.0, b.0)`, for
/// a struct of one field. A call to it is written out as that operation on the
/// call's own arguments, which is the comparison the program would have
/// written by hand, without the call around it.
///
/// Each operand appears in the body exactly once and in order, so writing the
/// body out evaluates the arguments as the call did, once each, first to last.
///
/// A small struct of several fields is written out too, `a.name == b.name &&
/// a.n == b.n`, with [`Shared`]: its body reads each operand more than once,
/// so each argument is a name or a literal by then, which reads the same
/// every time.
struct Forward {
    body: Expr,
    shared: Option<Shared>,
}

/// What writing out a body that reads its operands more than once needs: the
/// two parameters, and the function's locals, which the body's own bindings,
/// such as the `c` a field's order is bound to, get fresh copies of.
struct Shared {
    params: [LocalId; 2],
    locals: typed::Locals,
}

/// The most nodes a body that reads its operands more than once may be and
/// still be written out at each call. Comparing a struct of a text and a
/// number, the brief's `Key`, is 25 nodes as an `Ordered` and 11 as an
/// `Equal`; three such fields still fit. Past that the call costs little next
/// to the body.
const SMALL_BODY_MAX: usize = 40;

/// The most forwarding calls one call site is written out through: a struct of
/// one field whose field is another such struct forwards twice. The bound is
/// what keeps a chain that came back to itself finite; no type nests this deep
/// by hand.
const FORWARDS_MAX: usize = 8;

/// The generated `Equal`s and `Ordered`s that only forward ([`Forward`]).
fn forwards(built: &Built) -> HashMap<FuncIdx, Forward> {
    built
        .out
        .instances
        .iter()
        .filter(|i| matches!(i.op, Op::Eq | Op::Compare))
        .filter_map(|i| Some((i.func, forward_of(built.funcs.get(i.func))?)))
        .collect()
}

fn forward_of(f: &Func) -> Option<Forward> {
    let body = f.body()?;
    // `Generator::body` gives an `Equal` and an `Ordered` the two operands.
    let params = [0, 1].map(|i| *f.params.get(i).or_ice("a comparison has two parameters"));
    if let Some([a, b]) = operands(body) {
        // An operation of two operands at the top of a comparison is handed
        // the parameters or their fields (`Generator::eq`, `Generator::at`).
        ([root(a), root(b)] == params.map(Some))
            .then_some(())
            .or_ice("a comparison reads its parameters in order");
        let body = body.clone();
        return Some(Forward { body, shared: None });
    }
    (nodes(body) <= SMALL_BODY_MAX && through_fields(body, &params, false)).then(|| Forward {
        body: body.clone(),
        shared: Some(Shared {
            params,
            locals: f.locals.clone(),
        }),
    })
}

/// Whether `e` reads `params` only through their fields, `a.name`, and never
/// whole, as a match on an enum or an array's walk does: a struct's or a
/// tuple's comparison. `projected` says whether `e` is the base of a field.
fn through_fields(e: &Expr, params: &[LocalId; 2], projected: bool) -> bool {
    match &e.kind {
        ExprKind::Local(l) => projected || !params.contains(l),
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
            through_fields(base, params, true)
        }
        _ => {
            let mut only = true;
            typed::children(e, &mut |c| only = only && through_fields(c, params, false));
            only
        }
    }
}

/// `e` with each of `args` in place of the parameter it is passed for.
fn put(e: &mut Expr, params: &[LocalId; 2], args: &[Expr]) {
    if let ExprKind::Local(l) = &e.kind {
        let at = params.iter().position(|p| p == l);
        if let Some(arg) = at.and_then(|i| args.get(i)) {
            *e = arg.clone();
        }
        return;
    }
    typed::children_mut(e, &mut |c| put(c, params, args));
}

/// The two operands of a primitive operation or a call.
fn operands(e: &Expr) -> Option<&[Expr]> {
    match &e.kind {
        ExprKind::Prim { args, .. } => Some(&args[..]),
        ExprKind::Intrinsic { args, .. } | ExprKind::CallFunc { args, .. } => Some(args),
        _ => None,
    }
}

fn operands_mut(e: &mut Expr) -> Option<&mut [Expr]> {
    match &mut e.kind {
        ExprKind::Prim { args, .. } => Some(&mut args[..]),
        ExprKind::Intrinsic { args, .. } | ExprKind::CallFunc { args, .. } => Some(args),
        _ => None,
    }
}

/// The local a chain of projections reads.
fn root(e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => root(base),
        _ => None,
    }
}

/// Whether a field of `e` is read without anything around the read: `e` is a
/// local, or a projection of one, or a struct of one field written out at the
/// call, whose field [`graft`] takes as it stands.
///
/// A field of anything else, say a call's answer, keeps the field and drops
/// the rest, and the copy-and-patch backend writes that out as a retain and a
/// release the call never made. So [`expand`] names such an argument first.
fn projects_cheaply(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::StructLit { fields, .. } => fields.len() == 1,
        _ => Generator::duplicable(e),
    }
}

/// Binds each of `args` that isn't a name or a literal to a new local, in
/// order, and puts the local in its place, so that every argument projects
/// cheaply. The `let`s evaluate the arguments as the call did, once each,
/// first to last, and a name or a literal reads nothing that changes, so
/// where it is read doesn't matter.
fn name_arguments(args: &mut [Expr], locals: &mut typed::Locals) -> Vec<typed::Stmt> {
    let mut stmts = Vec::new();
    for arg in args.iter_mut().filter(|a| !Generator::duplicable(a)) {
        let (ty, span) = (arg.ty, arg.span);
        let local = locals.push(typed::Local {
            name: Name::new("forwarded"),
            ty,
            span,
        });
        let value = std::mem::replace(arg, Expr::new(ExprKind::Local(local), ty, span));
        stmts.push(typed::Stmt::Let {
            pattern: Pattern {
                kind: PatKind::Bind { local, sub: None },
                ty,
                span,
            },
            value,
            span,
        });
    }
    stmts
}

/// The chain of projections with `value` in place of the local it reads.
///
/// The one field of a struct written out at the call, `Id(a).0`, is `a`
/// itself: nothing is built to read it back.
fn graft(chain: &mut Expr, value: Expr) {
    let (ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. }) = &mut chain.kind else {
        *chain = value;
        return;
    };
    graft(base, value);
    // A struct written out here has one field: [`projects_cheaply`] let in
    // no other.
    if let ExprKind::StructLit { fields, .. } = &mut base.kind {
        *chain = fields
            .pop()
            .or_ice("a struct written out at a forward has one field");
    }
}

/// Writes out `e`, a call whose arguments are already rewritten, while it is a
/// call to a function that only forwards.
///
/// An argument that doesn't project cheaply, such as a call's answer, is
/// named first ([`name_arguments`]): `pick(xs, 0) == pick(xs, 1)` becomes a
/// block that binds each answer and compares their fields, and each answer
/// is released once, at the block's end.
///
/// A [`Shared`] body is written out only where `shared` says, which is
/// outside every other one: the calls it makes to its fields' comparisons stay
/// calls, so a struct of structs grows by one body, not by a body per level.
fn expand(
    e: &mut Expr,
    forwards: &HashMap<FuncIdx, Forward>,
    locals: &mut typed::Locals,
    shared: bool,
) {
    for _ in 0..FORWARDS_MAX {
        let ExprKind::CallFunc { func, args } = &mut e.kind else {
            return;
        };
        let Some(forward) = forwards.get(func) else {
            return;
        };
        if forward.shared.is_some() && !shared {
            return;
        }
        let cheap = |a: &Expr| match forward.shared {
            Some(_) => Generator::duplicable(a),
            None => projects_cheaply(a),
        };
        let stmts = if args.iter().all(cheap) {
            Vec::new()
        } else {
            name_arguments(args, locals)
        };
        let args = std::mem::take(args);
        let mut body = forward.body.clone();
        if let Some(s) = &forward.shared {
            let shift = locals.append(&s.locals);
            crate::compiler::middle::inline::shift_expr(&mut body, &shift);
            put(&mut body, &s.params.map(|p| shift.of(p)), &args);
            inline_forwards(&mut body, forwards, locals, false);
        } else {
            let parts = operands_mut(&mut body).or_ice("a forward's body has two operands");
            for (part, value) in parts.iter_mut().zip(args) {
                graft(part, value);
            }
        }
        body.span = e.span;
        if stmts.is_empty() {
            *e = body;
            continue;
        }
        // Every argument is a name now, so the tail binds nothing more.
        expand(&mut body, forwards, locals, shared);
        let (ty, span) = (body.ty, e.span);
        let tail = Some(Box::new(body));
        *e = Expr::new(ExprKind::Block { stmts, tail }, ty, span);
        return;
    }
}

/// Writes out every forwarding call left in a generated `Equal` or `Ordered`,
/// the only generated bodies that call one, then drops each forwarding
/// function nothing names any more, `named` being the ones a call site outside
/// them still calls. A backend compiles nothing under a dropped function.
fn fold_forwards(
    program: &mut Program,
    base: usize,
    instances: &[Instance],
    inits: &[FuncIdx],
    forwards: &HashMap<FuncIdx, Forward>,
    mut named: crate::hash::Set<FuncIdx>,
) {
    let compares: crate::hash::Set<FuncIdx> = instances
        .iter()
        .filter(|i| matches!(i.op, Op::Eq | Op::Compare))
        .map(|i| i.func)
        .chain(inits.iter().copied())
        .collect();
    named.extend(program.cell_equal.values().copied());
    let generated: Vec<FuncIdx> = program.funcs.ids().skip(base).collect();
    for i in generated {
        let Func { kind, locals, .. } = program.funcs.get_mut(i);
        if let FuncKind::Body(body) = kind {
            if compares.contains(&i) {
                inline_forwards(body, forwards, locals, true);
                names(body, &mut named);
            }
        }
    }
    for f in forwards.keys() {
        if !named.contains(f) {
            program.funcs.get_mut(*f).kind = FuncKind::Dropped;
        }
    }
}

fn inline_forwards(
    e: &mut Expr,
    forwards: &HashMap<FuncIdx, Forward>,
    locals: &mut typed::Locals,
    shared: bool,
) {
    typed::children_mut(e, &mut |c| inline_forwards(c, forwards, locals, shared));
    expand(e, forwards, locals, shared);
}

/// Every function `e` calls or takes the address of.
fn names(e: &Expr, out: &mut crate::hash::Set<FuncIdx>) {
    match &e.kind {
        ExprKind::CallFunc { func, .. }
        | ExprKind::FuncRef(func)
        | ExprKind::Closure { func, .. } => {
            out.insert(*func);
        }
        _ => {}
    }
    typed::children(e, &mut |c| names(c, out));
}

/// What a decode into an `F32` wants. `runtime.js`'s `$jsonF32` is the same
/// text.
const F32_WANTED: &str = "a number from -3.4028235e+38 to 3.4028235e+38";

/// What a decode into the integer type `p` wants: its range, in full, as
/// `runtime.js`'s `$jsonInteger` writes it.
fn integer_wanted(p: Prim) -> String {
    let unused = 128u32.saturating_sub(p.bits());
    let (low, high) = if p.is_signed() {
        let high = i128::MAX.checked_shr(unused).unwrap_or(0);
        ((-high).saturating_sub(1).to_string(), high.to_string())
    } else {
        (
            "0".to_string(),
            u128::MAX.checked_shr(unused).unwrap_or(0).to_string(),
        )
    };
    format!("an integer from {low} to {high}")
}
