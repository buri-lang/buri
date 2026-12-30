//! Monomorphization.
//!
//! A generic body is checked once, polymorphically; instantiating it is a
//! codegen concern (guides/compile-speed.md). This pass walks out from the
//! entry point and produces one concrete function per `(function, type
//! arguments)` pair it reaches, resolving every trait and effect call to a
//! direct one on the way.
//!
//! Because Buri has no dynamic dispatch — no trait objects, no virtual calls —
//! the call graph of direct calls is fully known once this runs, which is what
//! makes the tail-call elimination in `tail_calls.rs` exact.
//!
//! Reachability doubles as dead code elimination: an instance nothing calls is
//! never created, so the whole of `core/*` costs nothing in a program that
//! touches two functions of it.
//!
//! Every function this produces carries the symbol it will be defined under,
//! and **one symbol names one body**. That is the pass's own invariant rather
//! than a hope about it: `name_of` mangles a symbol from what identifies a
//! function, `Monomorphizer::instantiation` widens the tag two instantiations
//! of one generic would otherwise share, and `run` ends by checking that no
//! two defined functions left here alike — an internal error if any did,
//! because two bodies under one symbol is a miscompile on every backend and
//! nothing the author of the program could have done about it.

use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::resolve::{
    Checked, Extracted, Host, KnownIndexSet, Started, TestCase,
};
use crate::compiler::semantics::typed::{self, ExprKind, PatKind};
use crate::compiler::semantics::types::*;
use crate::diagnostics::{invariant_with, Diagnostic, Diagnostics, Invariant as _, Span};
use crate::hash::{fnv1a, Map as HashMap, FNV1A};
use buri_syntax::parsing::flat;

mod early_reads;
mod erase;
mod hand_written;
mod narrow;
mod seeks;
mod upsert;

/// What a concrete function *is*.
///
/// These were two `Option`s side by side. Both set meant the backend picked
/// the body and silently dropped the intrinsic, while `inline_intrinsic` took
/// the other view; neither set was a function the caller could call, which the
/// backend compiled to `return 0` — a trait method with no impl returning zero
/// at whatever type the caller expected.
#[derive(Clone)]
pub enum FuncKind {
    /// Requested but never built: a trait method with no impl, or a build that
    /// stopped after a diagnostic. Reaching one at run time is a compiler bug,
    /// so it compiles to an abort rather than to a value.
    Unbuilt,
    /// Reached by no root (`dce::run`): nothing calls it or names it, so a
    /// backend compiles nothing under it. Its slot stays, because indices
    /// must not move.
    Dropped,
    Body(typed::Expr),
    /// An operation the runtime supplies, by key.
    Intrinsic(String),
}

/// One concrete function in the output.
#[derive(Clone)]
pub struct Func {
    /// A stable, deterministic symbol, derived from the module path and name
    /// rather than from instantiation order.
    pub symbol: String,
    pub debug_name: String,
    pub params: Vec<LocalId>,
    pub locals: typed::Locals,
    pub kind: FuncKind,
    pub ret: Ty,
    /// A descriptor the backend passes as an extra argument. Only the test
    /// runner's `report` needs one: it renders both values on a failure, and
    /// rendering is the runner's rather than the program's.
    pub desc: Option<usize>,
    /// Whether the first parameter is an environment: `closures` lifted this
    /// function out of a lambda, and a closure's `env` word holds it.
    pub env: bool,
    pub span: Span,
}

/// A function with no name and no body yet.
impl Default for Func {
    fn default() -> Func {
        Func {
            symbol: String::new(),
            debug_name: String::new(),
            params: Vec::new(),
            locals: typed::Locals::new(),
            kind: FuncKind::Unbuilt,
            ret: Ty::UNIT,
            desc: None,
            env: false,
            span: Span::default(),
        }
    }
}

impl Func {
    pub fn body(&self) -> Option<&typed::Expr> {
        match &self.kind {
            FuncKind::Body(e) => Some(e),
            _ => None,
        }
    }

    pub fn body_mut(&mut self) -> Option<&mut typed::Expr> {
        match &mut self.kind {
            FuncKind::Body(e) => Some(e),
            _ => None,
        }
    }

    /// Takes the body out, leaving the function unbuilt. Only the inliner does
    /// this, and it puts one back.
    /// The function, with no body in place of the one it has: what a pass
    /// that skips it sees.
    pub fn without_body(&self) -> Func {
        Func {
            symbol: self.symbol.clone(),
            debug_name: self.debug_name.clone(),
            params: self.params.clone(),
            locals: self.locals.clone(),
            kind: match &self.kind {
                FuncKind::Body(_) => FuncKind::Unbuilt,
                kind => kind.clone(),
            },
            ret: self.ret,
            desc: self.desc,
            env: self.env,
            span: self.span,
        }
    }

    pub fn take_body(&mut self) -> Option<typed::Expr> {
        match std::mem::replace(&mut self.kind, FuncKind::Unbuilt) {
            FuncKind::Body(e) => Some(e),
            other => {
                self.kind = other;
                None
            }
        }
    }

    pub fn set_body(&mut self, e: typed::Expr) {
        self.kind = FuncKind::Body(e);
    }

    pub fn intrinsic_key(&self) -> Option<&str> {
        match &self.kind {
            FuncKind::Intrinsic(k) => Some(k),
            _ => None,
        }
    }
}

/// A function a program starts at, which takes nothing.
///
/// Only this module mints one, and only for a function it built with no
/// parameters: a started entry's wrapper ([`Root::push`]) and a `test` block,
/// whose body is never given any. A backend's thread door calls a root with no
/// arguments, and this type is why it may.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Root(FuncIdx);

impl Root {
    pub fn func(self) -> FuncIdx {
        self.0
    }

    /// Adds a function of no parameters to `funcs`, as a root.
    pub fn push(funcs: &mut Dense<FuncIdx, Func>, f: Nullary) -> Root {
        Root(funcs.push(Func {
            symbol: f.symbol,
            debug_name: f.debug_name,
            params: Vec::new(),
            locals: f.locals,
            kind: f.kind,
            ret: f.ret,
            desc: None,
            env: false,
            span: f.span,
        }))
    }

    /// A root at a slot a unit test's hand-built program says takes nothing.
    #[cfg(test)]
    pub(crate) fn assumed(func: FuncIdx) -> Root {
        Root(func)
    }
}

/// A [`Func`] with no parameters, and so no environment or descriptor: what
/// [`Root::push`] adds.
pub struct Nullary {
    pub symbol: String,
    pub debug_name: String,
    pub locals: typed::Locals,
    pub kind: FuncKind,
    pub ret: Ty,
    pub span: Span,
}

pub struct TestEntry {
    pub name: String,
    pub func: Root,
    pub module: String,
    pub span: Span,
}

/// One field of a described aggregate: its name and the descriptor of its
/// type. These were two `Vec`s side by side — `fields: Vec<String>` and
/// `types: Vec<usize>` — that had to be the same length, and the equality
/// generator iterates `types` alone while `show` reads `fields`, so a skew
/// made `show` read past its own name table.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DescField {
    pub name: String,
    pub ty: usize,
    pub ghost: bool,
}

/// A runtime type descriptor, for the structural operations `derive` generates.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Desc {
    /// Compared and rendered by value.
    Prim(Prim),
    Unit,
    /// Rendered as `Name { field: .., .. }` or `Name(..)`.
    Struct {
        name: String,
        record: bool,
        fields: Dense<FieldId, DescField>,
    },
    /// A `derive Flags` struct, stored as the word `prim`: compared, ordered
    /// and hashed as that word, and shown and encoded as the struct of `Bool`s
    /// it stands for. Field `i` of `n` is bit `n - 1 - i` (`middle::flags`).
    Flags {
        name: String,
        record: bool,
        fields: Dense<FieldId, DescField>,
        prim: Prim,
    },
    Enum {
        name: String,
        variants: Dense<VariantId, DescVariant>,
    },
    /// An `IndexSet<K>`, read by every walk as the list of its members, `list`
    /// the descriptor of `[K]`. `to` is its `toList` and `from` is
    /// `indexset.of`, each instantiated with `()` as its context, which no
    /// list operation reads.
    Members {
        list: usize,
        to: FuncIdx,
        from: FuncIdx,
    },
    Array(usize),
    Tuple(Dense<FieldId, usize>),
    /// `Option<T>`, whose value is the payload itself.
    Option(usize),
    /// A type with no structural rendering.
    Opaque(String),
}

impl Desc {
    /// Whether an enum's variants all carry nothing, so two values of it are
    /// equal exactly when they are the same tag.
    ///
    /// Derived rather than cached: it was a `bool` beside `variants`, and
    /// `eq_kind` turns `true` into `a === b`, which is *always false* for two
    /// separately built payload-carrying arrays.
    pub fn payloadless(&self) -> bool {
        match self {
            Desc::Enum { variants, .. } => variants.iter().all(|v| v.fields.is_empty()),
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DescVariant {
    pub name: String,
    pub record: bool,
    pub fields: Dense<FieldId, DescField>,
}

/// What a compiled program is run for.
///
/// `entry: Option<usize>` and `tests: Vec<TestEntry>` were two fields, so a
/// program with both was representable and the backend emitted the entry
/// epilogue *and* the test harness into one artifact; a program with neither
/// was an artifact with no roots at all, which the minifier then deleted
/// entirely. `Roots` already said there were exactly two cases; this is the
/// output side of the same statement.
///
/// Both are what the program starts by itself. An entry a `js` file calls
/// starts nothing, so its program's roots are no tests, and the entry is
/// [`Hosted::export`]'s.
pub enum ProgramRoots {
    Main(Root),
    Tests(Vec<TestEntry>),
}

impl ProgramRoots {
    pub fn tests(&self) -> &[TestEntry] {
        match self {
            ProgramRoots::Main(_) => &[],
            ProgramRoots::Tests(t) => t,
        }
    }
}

/// The files of a program's own source by id: what an operation written there
/// that aborts names under the abort's reason, as `file:line:col`.
#[derive(Clone, Default)]
pub struct AbortSites(
    std::sync::Arc<HashMap<crate::diagnostics::FileId, crate::diagnostics::SourceFile>>,
);

impl AbortSites {
    pub fn new(
        files: impl IntoIterator<Item = (crate::diagnostics::FileId, crate::diagnostics::SourceFile)>,
    ) -> AbortSites {
        AbortSites(std::sync::Arc::new(files.into_iter().collect()))
    }

    /// Whether it holds no file, so that no abort names a place.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `span` is in the program's own source, so that an abort there
    /// names its place.
    pub fn holds(&self, span: Span) -> bool {
        self.0.contains_key(&span.file)
    }

    /// `span`'s start as its file's name, line and column, or `None` outside
    /// the program's own source: what [`AbortSites::place`] spells out.
    pub fn line_col(&self, span: Span) -> Option<(&str, usize, usize)> {
        let file = self.0.get(&span.file)?;
        let (line, col) = file.line_col(span.start);
        Some((&file.name, line, col))
    }

    /// `span`'s start as `file:line:col`, or `None` outside the program's own
    /// source.
    pub fn place(&self, span: Span) -> Option<String> {
        let (name, line, col) = self.line_col(span)?;
        // By hand rather than `format!`: one exact allocation and no
        // formatter, since a build places every checked operation it lowers.
        let width = |n: usize| {
            n.checked_ilog10()
                .map_or(1, |w| (w as usize).saturating_add(1))
        };
        let push = |out: &mut String, n: usize| {
            let mut unit = 10usize.pow(width(n).saturating_sub(1) as u32);
            while unit > 0 {
                out.push(char::from(
                    b'0'.wrapping_add((n.checked_div(unit).unwrap_or(0) % 10) as u8),
                ));
                unit /= 10;
            }
        };
        let mut place = String::with_capacity(
            name.len()
                .saturating_add(width(line))
                .saturating_add(width(col))
                .saturating_add(2),
        );
        place.push_str(name);
        place.push(':');
        push(&mut place, line);
        place.push(':');
        push(&mut place, col);
        Some(place)
    }
}

pub struct Program {
    pub funcs: Dense<FuncIdx, Func>,
    pub roots: ProgramRoots,
    pub descriptors: Vec<Desc>,
    /// The path of the module that declares each descriptor's type, at the
    /// same index as [`Program::descriptors`]. `None` for a type with no
    /// declaring module of its own: `[T]`, a tuple, `Option`, an opaque.
    ///
    /// It is recorded here because `middle::derives` runs with a `Program` and
    /// no `Tables`, and a derived function has to be told which codegen unit it
    /// belongs in — the unit of the type it was derived for. Without it every
    /// derived function in the program lands in `root`, which is then
    /// invalidated by any new derive anywhere.
    pub desc_modules: Vec<Option<String>>,
    /// Which descriptor describes a type, so the backend can compile a
    /// structural operation *at* a type instead of calling a runtime walker
    /// that rediscovers the shape on every element.
    pub desc_index: HashMap<Ty, usize>,
    /// The generated `Equal` for each type a reactive **cell** holds.
    ///
    /// Filled by `middle::derives` and read by both native backends, which wrap
    /// each function in the C-ABI thunk the graph compares through
    /// (`cli/runtime/ui.rs`'s `Equal`). Monomorphization fills it first for a
    /// type that reaches a hand-written `Equal`, on every backend, and the
    /// JavaScript one hands that function to `$ui_write`. Every other type is
    /// compared with `$eq` there.
    ///
    /// [`Monomorphizer::build_fn`] is what puts a descriptor in
    /// [`Program::desc_index`] for these types in the first place: a cell's `T`
    /// reaches no `derive` call site of its own, so without a descriptor there
    /// would be nothing for the pass to generate from.
    pub cell_equal: HashMap<Ty, FuncIdx>,
    /// What every declared type is made of. See [`Shapes`].
    pub shapes: std::sync::Arc<Shapes>,
    /// The stylesheet the static `ui/style` literals in this program extracted
    /// to, merged and deduped across every module it links.
    ///
    /// It travels on the program because it is *part of the artifact*: the
    /// JavaScript backend hands it to `mount`, which puts it in the document.
    /// Empty for every program that never styles anything, which is every
    /// program that is not a user interface.
    pub stylesheet: String,
    /// The files of the program's own source, for naming where an abort was
    /// raised ([`AbortSites::place`]). Empty until the build fills it, which
    /// it does only for the backends that print a place, and then an abort
    /// raised in the standard library still names nothing.
    pub sites: AbortSites,
    /// Whether any style in this program can reach the **inline tier** — one
    /// property lowered to a `style=` declaration at run time, rather than to
    /// a class the compiler put in the sheet.
    ///
    /// It travels on the program for the reason [`Program::stylesheet`] does,
    /// and it exists because the machinery is 3.5 KB that dead-code
    /// elimination cannot see: the runtime's collector names the lowering
    /// unconditionally, so *every* user interface paid for the tier and a
    /// program whose styles are all static paid for it twice over. The backend
    /// binds the lowering through a hole in the runtime when this is true and
    /// leaves the hole empty when it is false, which is the same mechanism
    /// `$ui_sheet` already uses and is what makes the tier droppable.
    ///
    /// [`crate::compiler::semantics::styles::Reached::inline`] is what decides
    /// it, and says why an over-approximation is the safe side.
    pub inline_styles: bool,
    /// Whether an `Animation` can reach the inline tier, which is when the
    /// backend binds the lowering that knows it (`$tree_motion`) in place of
    /// the plain one. Decided the way [`Program::inline_styles`] is.
    pub inline_animations: bool,
    /// Whether this program can build a `ui/theme` `Theme`.
    ///
    /// The same shape as [`Program::inline_styles`] and for the same reason:
    /// `mount` installs themes unconditionally, so 1.7 KB of resolution,
    /// rendering and switching shipped in every user interface — including one
    /// with no design tokens at all, which can only ever hand `mount` an empty
    /// list.
    pub themes: bool,
    /// Whether this program can build a `ui/node` icon.
    ///
    /// The same shape as the two above and for the same reason: the renderer
    /// would otherwise name `$tree_icon` unconditionally, so 2.5 KB of SVG
    /// parser and allow lists shipped in every user interface — including one
    /// with no artwork anywhere in it.
    pub icons: bool,
    /// Whether this program can build a `ui/node` tooltip — the same shape as
    /// `icons`: the listeners that show and hide a bubble ship only in an
    /// artifact that has one.
    pub tooltips: bool,
    /// Whether this program can build a `ui/node` drawing — the same shape as
    /// `tooltips`: the renderer that builds its shapes ships only in an
    /// artifact that has one.
    pub drawings: bool,
    /// The chunks `core/lazy`'s `load` split out of this artifact, numbered by
    /// their position here.
    ///
    /// Empty for every program that loads nothing lazily, and for every backend
    /// that has no second file to put one in — `middle::chunks` is what fills
    /// it, and it is the only thing that does.
    pub chunks: Vec<Chunk>,
    /// What a repository platform's `js` file stands in for: the methods it
    /// implements, and what the artifact hands it.
    pub hosted: Hosted,
    /// The declaration and type arguments each function was built from, by slot
    /// in [`Program::funcs`], with none for a function that isn't generic. Only
    /// `buri test --coverage=mcdc` reads it, to name the instantiation a branch
    /// ran in and to read decisions off the code the probes go in.
    pub instances: HashMap<FuncIdx, (FnId, Vec<Ty>)>,
    /// The standard-library functions with a body that a JavaScript engine
    /// answers itself, by slot and with their runtime key: see [`ENGINE_KEYS`].
    /// [`crate::compiler::middle::use_engine`] is what makes each an
    /// intrinsic, for the JavaScript build only.
    pub engine: Vec<(FuncIdx, String)>,
    /// `core/orderedmap`'s `seek` at `Int` and at `Str` keys, by slot and
    /// with the runtime key of the scan that answers it: see
    /// [`crate::compiler::middle::use_runtime_seeks`], which makes them
    /// intrinsics for a native build.
    pub runtime_seeks: Vec<(FuncIdx, String)>,
    /// Statically verified spans from `buri-verify` (`--release` builds).
    /// When `verified.active` is false (dev builds), runtime guards are emitted
    /// for `requires` and struct `invariant` clauses and `list.at` checks bounds.
    pub verified: VerifiedSpans,
}

/// Statically verified elision spans produced by `buri-verify`.
#[derive(Clone, Debug, Default)]
pub struct VerifiedSpans {
    /// True when static verification ran and passed for the whole program.
    pub active: bool,
    /// `list.at(xs, i)` call spans proven in-bounds (`0 <= i < xs.length()`).
    pub unchecked_at: crate::hash::Set<Span>,
    /// Integer `/` or `%` expression spans proven safe (`rhs != 0` and no `MIN / -1`).
    pub safe_divs: crate::hash::Set<Span>,
    /// Integer `+`, `-`, or `*` expression spans proven free of overflow.
    pub no_overflow: crate::hash::Set<Span>,
}

/// A program built for a repository platform, as far as its `js` file is
/// concerned.
///
/// Empty for every other program, which is nearly all of them.
#[derive(Clone, Debug, Default)]
pub struct Hosted {
    /// The intrinsic keys a platform's `js` file implements: every method a
    /// platform's `platform.buri` declares without a body, such as
    /// `//platform/cloudflare_worker.HostKv.get` or `web.HostLocation.path`.
    ///
    /// A call to one may suspend on JavaScript, so the JavaScript backend's
    /// parking column is seeded with them as it is with the host's blocking
    /// keys, except for the ones in `synchronous`.
    pub js_implemented: std::collections::BTreeSet<String>,
    /// The keys of `js_implemented` whose function the `js` file writes
    /// without `async`: a call answers at once, so it does not park, and the
    /// backend checks at the call that it did not answer a promise anyway.
    pub synchronous: std::collections::BTreeSet<String>,
    /// `platform/effect`'s `Request` and `Response`, which cross as the Fetch
    /// standard's.
    pub request: Option<TyConId>,
    pub response: Option<TyConId>,
    /// The entries the artifact hands to its `js` file, in place of starting
    /// itself: [`Roots::Handed`]'s.
    pub exports: Vec<Export>,
    /// Whether that file imports `buri:ui`, so the artifact hands it the
    /// reactive graph too.
    pub ui: bool,
}

/// An entry a `js` file calls, and the name the file imports it under.
#[derive(Clone, Debug)]
pub struct Export {
    pub name: String,
    pub func: FuncIdx,
}

/// One lazily loaded chunk: the function `core/lazy`'s `load` was handed, and
/// the functions only that one reaches.
///
/// The root is a slot in [`Program::funcs`], because that is what `middle::dce`
/// answers in. The members are symbols, which is what the backend moves.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub root: FuncIdx,
    /// `root` included. Every function that leaves the artifact for this file.
    pub members: Vec<String>,
}

/// What every declared type is made of, in a form a pass holding no `Tables`
/// can still substitute into.
///
/// Recorded here for the reason [`Program::desc_modules`] is: the question is a
/// `Tables` question and the pass that asks it is handed a `Program`.
/// `middle::rc` decides whether a value carries a reference count, and
/// `middle::native` — the pipeline that runs it — takes no `Tables`; a type it
/// could not classify got no reference operations at all, which is a leaked
/// block per value of it. Both native backends ask *rc's* question rather than
/// the layout table's wherever they generate one half of a pair rc completes
/// (`stencil::emit`'s `rc_counted`), and they build their classifier from a
/// `Program` too, so the answer has to travel with the program or the two
/// halves disagree.
///
/// Keyed by constructor rather than by instantiated type, and holding the
/// *declared* field types with `Ty::Param` still in them: a type first spelled
/// after this pass has run — `derives` and `closures` both build them — is then
/// answered by substituting its own arguments, rather than being absent.
#[derive(Clone, Debug, Default)]
pub struct Shapes {
    /// By `TyConId`, in `Tables::tycons` order.
    pub cons: Vec<ConShape>,
    /// By `CtxTypeId`: the type of each effect binding, in binding order.
    pub ctxs: Vec<Vec<Ty>>,
    /// Which types can hand over a capability. See [`Effects`].
    pub effects: Effects,
    /// `Option`, which a generated decoder spells to index a list
    /// (`middle::derives`).
    pub option: Option<TyConId>,
    /// `ui/node`'s `NodeKind`, whose module is the user interface tree a
    /// backend's runtime reads (`js::park::answers_too_late`).
    pub node: Option<TyConId>,
    /// By `TyConId`: whether the constructor is a 2-variant non-`Option` enum
    /// with one empty variant and one non-empty variant (candidate for
    /// [`crate::compiler::middle::layout::EnumRepr::PointerNiche`]).
    pub pointer_niche_candidates: Vec<bool>,
}

/// What one type constructor is made of.
#[derive(Clone, Debug)]
pub enum ConShape {
    Prim(Prim),
    /// A struct's declared fields, in declaration order.
    Struct(Vec<Ty>),
    /// Every variant's fields concatenated. A type carries a count when *any*
    /// variant's field does, so the union over variants is the accumulation
    /// the question wants and the tags are not part of it.
    Enum(Vec<Ty>),
}

/// `Tables::is_effect_carrying`, in a form a pass holding no `Tables` can ask
/// of a **monomorphized** type.
///
/// Recorded on the program for [`Shapes`]'s reason, and asked by one caller:
/// `middle::rc` refines the `can_park` column at an indirect call by asking
/// whether the callee's type accepts anything effect-carrying. A function
/// value that receives no capability cannot reach one — it may not capture one
/// (SPEC 10.6) and may not construct one (SPEC 11.3, and 10.4's clause: a
/// context is built only in `main`'s body or a test, neither of which anybody
/// calls) — so it cannot park.
///
/// **Empty answers `true` everywhere**, which is the conservative direction:
/// a hand-built `Program` with no table gets the column it had before this
/// refinement rather than a precise answer nothing computed.
#[derive(Clone, Debug, Default)]
pub struct Effects {
    /// By `TyConId`, in `Tables::tycons` order.
    pub cons: Vec<ConEffects>,
}

/// One constructor's two effect-system facts.
#[derive(Clone, Debug, Default)]
pub struct ConEffects {
    /// The constructor implements an effect, so a value of it *is* a
    /// capability — `Tables::con_carries_effect`. `platform/host`'s `HostFileSystem` is
    /// one; `platform/effect`'s `Scope` is the one the standard library passes
    /// *as an ordinary argument*, and so the one this question is asked
    /// about most.
    pub implements: bool,
    /// The only effect the constructor implements is `platform/effect`'s
    /// `Allocator`, whose use nobody sees but by running out of memory.
    pub allocates: bool,
    /// Per type argument: whether holding the constructor can hand that
    /// argument back — `Tables::provides`. A `Node<C>` whose `C` appears only
    /// as a handler's parameter provides nothing, which is why a user
    /// interface is a function with one context rather than two.
    pub provides: Vec<bool>,
}

impl Effects {
    /// Whether a value of this type can hand over an effect (SPEC 10.2).
    ///
    /// The arms of `Tables::is_effect_carrying`, minus the one for
    /// `Ty::Param`: this is asked after monomorphization, where a rigid
    /// generic has been substituted away, and an unexpected one answers
    /// `true` rather than guessing.
    pub fn carries(&self, ty: &Ty) -> bool {
        self.hands_over(ty, false)
    }

    /// Whether a value of this type can hand over an effect other than an
    /// allocator: one whose use a program's output can show.
    pub fn carries_more_than_memory(&self, ty: &Ty) -> bool {
        self.hands_over(ty, true)
    }

    /// [`Effects::carries`], not counting an allocator where `memory` says.
    fn hands_over(&self, ty: &Ty, memory: bool) -> bool {
        match ty.kind() {
            TyKind::Ctx(..) => true,
            TyKind::Con(id, args) => match self.cons.get(id.index()) {
                Some(row) => {
                    row.implements && !(memory && row.allocates)
                        || args.iter().enumerate().any(|(k, a)| {
                            row.provides.get(k).copied().unwrap_or(true)
                                && self.hands_over(a, memory)
                        })
                }
                None => true,
            },
            TyKind::Array(e) => self.hands_over(e, memory),
            TyKind::Tuple(es) => es.iter().any(|e| self.hands_over(e, memory)),
            // Only the result counts. A function that *accepts* a context is
            // not one that carries one — `fn(C, A) => B` is exactly the shape
            // `list.mapCtx` takes, and SPEC 10.6 mandates it.
            TyKind::Fn(_, r) => self.hands_over(r, memory),
            TyKind::Unit => false,
            // Nothing monomorphization emits, so the answer that cannot be
            // wrong.
            TyKind::Var(_) | TyKind::Param(_) | TyKind::SelfTy | TyKind::Error => true,
        }
    }

    /// Whether a function of this type can be handed a capability, and so
    /// whether a value of it could ever reach an operation that waits.
    ///
    /// Anything that is not a function type answers `true`: a `CallValue`
    /// whose callee is not typed as a function is a program the checker did
    /// not produce.
    pub fn fn_takes_effect(&self, ty: &Ty) -> bool {
        match ty.kind() {
            TyKind::Fn(params, _) => params.iter().any(|p| self.carries(p)),
            _ => true,
        }
    }
}

/// [`Shapes`] for the whole compilation, which is every declared type rather
/// than only the reached ones: a shape is two clones of a field list, the
/// question is asked at types no body names, and a table with a hole in it is
/// the defect this exists to close.
fn shapes_of(tables: &Tables, module_paths: &[String]) -> Shapes {
    let mut cons = Vec::with_capacity(tables.tycons.len());
    let mut pointer_niche_candidates = Vec::with_capacity(tables.tycons.len());
    for c in tables.tycons.iter() {
        let mut candidate = false;
        let shape = match &c.def {
            TyDef::Prim(p) => ConShape::Prim(*p),
            TyDef::Struct { fields, .. } => ConShape::Struct(
                fields
                    .iter()
                    .map(|f| if f.ghost { Ty::UNIT } else { f.ty })
                    .collect(),
            ),
            TyDef::Enum { variants } => {
                if let [v0, v1] = variants.as_slice() {
                    candidate = v0.fields.is_empty() != v1.fields.is_empty();
                }
                ConShape::Enum(
                    variants
                        .iter()
                        .flat_map(|v| v.fields.iter().map(|f| f.ty))
                        .collect(),
                )
            }
        };
        cons.push(shape);
        pointer_niche_candidates.push(candidate);
    }
    let ctxs = tables
        .ctx_types
        .iter()
        .map(|c| c.bindings.iter().map(|(_, t)| *t).collect())
        .collect();
    let effects = Effects {
        cons: tables
            .tycons
            .entries()
            .map(|(id, c)| ConEffects {
                implements: tables.con_carries_effect(id),
                allocates: tables.con_carries_effect(id)
                    && tables
                        .traits_of_con(id)
                        .iter()
                        .map(|t| tables.trait_(*t))
                        .filter(|t| t.is_effect)
                        .all(|t| {
                            t.name == "Allocator"
                                && module_paths.get(t.module.index()).map(String::as_str)
                                    == Some("platform/effect")
                        }),
                provides: (0..c.generics.len())
                    .map(|k| tables.provides(id, k))
                    .collect(),
            })
            .collect(),
    };
    Shapes {
        cons,
        ctxs,
        effects,
        option: None,
        node: None,
        pointer_niche_candidates,
    }
}

/// What a queued instance is.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Fn(FnId, Vec<Ty>),
    /// An assertion as code outside the standard library calls it: `Fn`'s
    /// instance with one more parameter, the call's site, which its body
    /// hands `test.at` before anything else ([`Monomorphizer::site_of`]).
    Sited(FnId, Vec<Ty>),
    /// A named `context` declaration and its constructor.
    CtxCtor(ContextDeclId, FnId),
    /// A test body, and where it sits in `checked.tests`.
    Test(usize, Box<TestCase>),
    /// A derive at a type whose shape reaches a hand-written `impl` of the same
    /// trait, generated one level deep. `ctx` is `Show`'s context type.
    /// `unbounded` walks a type with no `impl` of the trait too, for a `T` that
    /// carries no bound (`hand_written::Deriving::unbounded`).
    Derived {
        derive: hand_written::Derivable,
        ty: Ty,
        ctx: Option<Ty>,
        unbounded: bool,
    },
    /// The rest of a list after its first element, for `Derived` at `[elem]`.
    DerivedItems {
        derive: hand_written::Derivable,
        elem: Ty,
        ctx: Option<Ty>,
        unbounded: bool,
    },
    /// `Derived`'s `Show` at a type that can hold itself, appending to the
    /// string it is handed (`hand_written::Monomorphizer::rendered`).
    DerivedInto {
        derive: hand_written::Derivable,
        ty: Ty,
        ctx: Option<Ty>,
        unbounded: bool,
    },
}

pub struct Monomorphizer<'a> {
    checked: &'a Checked,
    /// The bodies and constants built from, and the styles they hold.
    extracted: Extracted<'a>,
    diags: &'a mut Diagnostics,
    /// Every function requested so far. `enqueue` pushes a head, named and
    /// unbuilt, and each is built once, off `queue`.
    funcs: Dense<FuncIdx, Func>,
    index: HashMap<Key, FuncIdx>,
    /// A requested function still to build: its key and its slot.
    queue: Vec<(Key, FuncIdx)>,
    /// The descriptors made so far, by slot: each slot is reserved before
    /// its type's parts are described, so a recursive type terminates.
    descriptors: std::collections::BTreeMap<usize, Desc>,
    desc_modules: Vec<Option<String>>,
    desc_index: HashMap<Ty, usize>,
    module_paths: Vec<String>,
    /// By module index, whether the module is the standard library's.
    standard: Vec<bool>,
    /// See [`Monomorphizer::engine_answers`].
    engine_fns: HashMap<FnId, bool>,
    /// The locals of the body being rewritten, parked here so that
    /// [`Monomorphizer::rewrite_call_args`] can add the ones the adapter it
    /// builds needs. A `LocalId` is an index into one function's table, so an
    /// adapter's parameters have to be entries in the table of the function
    /// the adapter is written into.
    locals: typed::Locals,
    /// See [`Hosted::js_implemented`].
    js_implemented: std::collections::BTreeSet<String>,
    /// See [`Program::engine`].
    engine: Vec<(FuncIdx, String)>,
    /// See [`Program::runtime_seeks`].
    runtime_seeks: Vec<(FuncIdx, String)>,
    /// What the walks of [`hand_written`] found, kept so a type is walked
    /// once however many derives ask about it.
    walks: hand_written::Walks,
    /// See [`Program::cell_equal`]: here, the cells whose type reaches a
    /// hand-written `Equal`, which a descriptor cannot see.
    cell_equal: HashMap<Ty, FuncIdx>,
    /// Whether to instantiate erasable type parameters at `()` (`erase.rs`).
    erase: bool,
    /// Which of each declaration's type parameters are erasable.
    erasable: HashMap<FnId, std::rc::Rc<[bool]>>,
    /// Whether to narrow a context to the effects a callee names
    /// (`narrow.rs`).
    narrow: bool,
    /// By declaration index, what `narrow.rs` knows of each type parameter
    /// that may be narrowable; `None` until asked.
    narrowable: Vec<Option<std::rc::Rc<[Option<CtxTypeId>]>>>,
    /// Per declaration and type parameter, whether it keeps every type built
    /// from it away from the runtime (`narrow.rs`).
    ctx_kept: HashMap<(FnId, usize), bool>,
    /// Per declaration, what its own body says to that (`narrow.rs`).
    kept_facts: HashMap<FnId, std::rc::Rc<narrow::Facts>>,
    /// The function supplying a trait method in each written `impl`.
    impl_methods: HashMap<(TraitId, MethodId), narrow::Impls>,
    /// The narrowed contexts, by their effects; empty unless `narrow`.
    narrowed_ctx: HashMap<Vec<TraitId>, CtxTypeId>,
    /// See [`Monomorphizer::canonical`].
    ctx_canon: std::cell::RefCell<HashMap<Vec<(TraitId, Ty)>, Ty>>,
    /// What `upsert.rs` rewrites a map's read and write back into.
    upserts: upsert::Upserts,
    /// `core/orderedmap`'s `seek`, which a native build answers from the
    /// runtime at `Int` and `Str` keys.
    seeks: seeks::Seeks,
    /// The collection reads `early_reads.rs` moves.
    early: early_reads::EarlyReads,
    /// Whether the body being built is outside the standard library, the only
    /// code whose reads and writes back `upsert.rs` rewrites.
    upsert_here: bool,
    /// The module of the body being built when it is outside the standard
    /// library: where an assertion it calls was written ([`Monomorphizer::site_of`]).
    site_module: Option<usize>,
    /// Whether the body being built is a `test`'s own, whose sites are
    /// [`assertion_site`]'s short form.
    site_in_test: bool,
    /// By module index, whether a call into the module asserts: it is
    /// `core/testing/assert` or `core/testing/check`.
    asserting: Vec<bool>,
    /// Each module's syntax tree by index, for naming an assertion's site.
    /// Empty for a program that is not a test's, which marks no sites.
    trees: Vec<&'a flat::Tree>,
    /// A module's calls by span, each with its node in the module's tree:
    /// listed the first time one of its assertions is marked.
    calls: HashMap<usize, Vec<(u32, u32, u32)>>,
    /// A started entry's wrapper and the entry it calls, which
    /// [`Unfinished::finish`] names together ([`Monomorphizer::started`]).
    wrappers: Vec<(FuncIdx, FuncIdx)>,
    /// Whether static verification passed (`--release`): skips dev runtime
    /// traps for `requires` and struct `invariant` clauses on internal calls.
    verified_active: bool,
    /// Functions callable across an untrusted external boundary (`main` and
    /// hosted/bare JS/FFI handlers), which keep `requires` and parameter struct
    /// `invariant` runtime guards enabled even in `--release`.
    external_entries: crate::hash::Set<FnId>,
    /// Guard flag preventing infinite recursion when rewriting a struct
    /// invariant that constructs the same struct type.
    in_contract_guard: bool,
    /// Memoized helper functions checking runtime struct invariants for a given
    /// parameter type at external entrypoints (handles structs, enums, tuples,
    /// arrays, and recursive types).
    inv_guards: HashMap<Ty, FuncIdx>,
}

/// What names a program's functions ([`Unfinished::finish`]).
struct Namer<'a> {
    checked: &'a Checked,
    module_paths: &'a [String],
    /// Each declaration's symbol before its instantiation tag, and its debug
    /// name, which every instantiation of it shares.
    names: HashMap<FnId, (String, String)>,
    /// Each module's path as it starts a symbol, by the module's index: a
    /// module declares many functions, and its path is most of each name.
    module_symbols: HashMap<usize, String>,
    /// Each type argument's [`Mangled`] spelling, which a tag hashes.
    mangled: HashMap<Ty, String>,
    /// Every instantiation symbol minted so far, against the type arguments
    /// that minted it. See [`Namer::instantiation`]: it is what makes
    /// the six-character hash a *tag* rather than an identity — the hash names
    /// an instantiation only until a second one lands on it, and then both are
    /// told apart by something wider.
    ///
    /// Only symbols carrying a hash are in it. A symbol with no type arguments
    /// is its module, owner and name, and two of *those* on one key is a
    /// naming bug rather than a hash collision — [`one_symbol_per_function`]
    /// is what answers for that, and disambiguating it here would hide it.
    taken: HashMap<String, u64>,
}

/// An assertion's site written outside a `test`'s own body, as one `I64`:
/// the [`module_tag`] of the module it was written in, above the index of the
/// token the call starts at.
///
/// An assertion in a `test`'s body is the short form, the token's index alone,
/// in the module of the test that failed. Under 2^32 it is a 32-bit immediate,
/// where this form is a 64-bit word the stencil backend pools.
pub fn assertion_site(module: &str, token: u32) -> u64 {
    (module_tag(module) << 32) | u64::from(token)
}

/// A module path's FNV-1a hash in 31 bits and never 0, so a site in the long
/// form stays a positive `I64` at or above 2^32. `buri test` finds the file by
/// the tag of each file it loaded.
pub fn module_tag(module: &str) -> u64 {
    let hash = module.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    u64::from(hash & 0x7fff_ffff).max(1)
}

pub fn run(
    checked: &Checked,
    module_paths: Vec<String>,
    diags: &mut Diagnostics,
    roots: Roots<'_>,
) -> Program {
    run_erasing(checked, module_paths, diags, roots, true)
}

/// [`run`], with `erase` saying whether instantiations that differ only in a
/// type they don't use share one body (`erase.rs`). Coverage passes `false`,
/// because it reports each instantiation on its own.
pub fn run_erasing(
    checked: &Checked,
    module_paths: Vec<String>,
    diags: &mut Diagnostics,
    roots: Roots<'_>,
    erase: bool,
) -> Program {
    run_extracted(
        checked,
        checked.extracted(),
        module_paths,
        diags,
        roots,
        erase,
        false,
        Vec::new(),
    )
}

/// [`run_erasing`], building from `extracted` rather than `checked`'s own:
/// one program's restyled bodies in a compilation several share.
///
/// `trees` is each module's syntax tree, by the index `module_paths` gives
/// it. A test program passes them so that each assertion names the call it
/// was written as; any other program passes none.
#[allow(clippy::too_many_arguments)]
pub fn run_extracted(
    checked: &Checked,
    extracted: Extracted<'_>,
    module_paths: Vec<String>,
    diags: &mut Diagnostics,
    roots: Roots<'_>,
    erase: bool,
    narrow: bool,
    trees: Vec<&flat::Tree>,
) -> Program {
    run_extracted_with_verified(
        checked,
        extracted,
        module_paths,
        diags,
        roots,
        erase,
        narrow,
        trees,
        VerifiedSpans::default(),
    )
}

/// [`run_extracted`] carrying static verification hints from `buri-verify`.
#[allow(clippy::too_many_arguments)]
pub fn run_extracted_with_verified(
    checked: &Checked,
    extracted: Extracted<'_>,
    module_paths: Vec<String>,
    diags: &mut Diagnostics,
    roots: Roots<'_>,
    erase: bool,
    narrow: bool,
    trees: Vec<&flat::Tree>,
    verified: VerifiedSpans,
) -> Program {
    let (mut program, unfinished) = run_unfinished_with_verified(
        checked,
        extracted,
        module_paths,
        diags,
        roots,
        erase,
        narrow,
        trees,
        verified,
    );
    unfinished.finish(&mut program, diags);
    program
}

/// [`run_extracted`], stopping short of what only a program that will be
/// compiled needs: its symbols and its styles ([`Unfinished`]).
///
/// For a caller that asks first what a program reaches and may then throw it
/// away, as `buri test` does dividing a batch of suites between binaries.
#[allow(clippy::too_many_arguments)]
pub fn run_unfinished<'a>(
    checked: &'a Checked,
    extracted: Extracted<'a>,
    module_paths: Vec<String>,
    diags: &mut Diagnostics,
    roots: Roots<'_>,
    erase: bool,
    narrow: bool,
    trees: Vec<&flat::Tree>,
) -> (Program, Unfinished<'a>) {
    run_unfinished_with_verified(
        checked,
        extracted,
        module_paths,
        diags,
        roots,
        erase,
        narrow,
        trees,
        VerifiedSpans::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_unfinished_with_verified<'a>(
    checked: &'a Checked,
    extracted: Extracted<'a>,
    module_paths: Vec<String>,
    diags: &mut Diagnostics,
    roots: Roots<'_>,
    erase: bool,
    narrow: bool,
    trees: Vec<&flat::Tree>,
    verified: VerifiedSpans,
) -> (Program, Unfinished<'a>) {
    let verified_active = verified.active;
    let _phase = crate::profile::enter(crate::profile::Phase::Monomorphize);
    let upserts = upsert::Upserts::find(checked, &module_paths);
    let seeks = seeks::Seeks::find(checked, &module_paths);
    let early = early_reads::EarlyReads::find(checked, &module_paths);
    let mut m = Monomorphizer {
        checked,
        extracted,
        diags,
        // Room for every declared function, which a program rarely
        // instantiates more of: growing moved every function to fresh memory.
        funcs: Dense::with_capacity(checked.tables.fns.len()),
        index: HashMap::default(),
        queue: Vec::new(),
        descriptors: std::collections::BTreeMap::new(),
        desc_modules: Vec::new(),
        desc_index: HashMap::default(),
        standard: module_paths
            .iter()
            .map(|m| crate::compiler::standard_library::find(m).is_some())
            .collect(),
        asserting: module_paths
            .iter()
            .map(|p| {
                p == "core/testing/assert"
                    || p == "core/testing/check"
                    || p == "core/testing/statemachine"
                    || p == "core/testing/relation"
            })
            .collect(),
        module_paths,
        engine_fns: HashMap::default(),
        locals: typed::Locals::new(),
        js_implemented: std::collections::BTreeSet::new(),
        engine: Vec::new(),
        runtime_seeks: Vec::new(),
        walks: hand_written::Walks::default(),
        cell_equal: HashMap::default(),
        erase,
        erasable: HashMap::default(),
        narrow,
        narrowable: Vec::new(),
        ctx_kept: HashMap::default(),
        kept_facts: HashMap::default(),
        impl_methods: HashMap::default(),
        narrowed_ctx: match narrow {
            true => narrow::narrowed_contexts(&checked.tables),
            false => HashMap::default(),
        },
        ctx_canon: Default::default(),
        upserts,
        seeks,
        early,
        upsert_here: false,
        site_module: None,
        site_in_test: false,
        trees,
        calls: HashMap::default(),
        wrappers: Vec::new(),
        verified_active,
        external_entries: {
            let mut entries = crate::hash::Set::default();
            match roots {
                Roots::Main(entry) => {
                    entries.insert(entry.func());
                }
                Roots::Handed(handed) => {
                    for &(entry, _) in handed {
                        let f = match entry {
                            Handed::Hosted(e) => e.func(),
                            Handed::Bare(f) => f,
                        };
                        entries.insert(f);
                    }
                }
                Roots::Tests | Roots::TestsIn(_) => {}
            }
            entries
        },
        in_contract_guard: false,
        inv_guards: HashMap::default(),
    };

    let mut exports = Vec::new();
    let program_roots = match roots {
        Roots::Main(entry) => ProgramRoots::Main(m.started(entry)),
        Roots::Handed(entries) => {
            for &(entry, name) in entries {
                let func = m.handed(entry);
                exports.push(Export {
                    name: name.to_string(),
                    func,
                });
            }
            ProgramRoots::Tests(Vec::new())
        }
        Roots::Tests | Roots::TestsIn(_) => {
            let mut tests = Vec::new();
            for case in &m.checked.tests {
                // Numbered within the program, so a suite's tests are the same
                // functions whatever else its compilation checked.
                let i = tests.len();
                let module = m
                    .module_paths
                    .get(case.module.index())
                    .cloned()
                    .unwrap_or_default();
                if let Roots::TestsIn(modules) = roots {
                    if !modules.contains(&module) {
                        continue;
                    }
                }
                // Built with no parameters: see `Key::Test` in `build`.
                let func = Root(m.request(Key::Test(i, Box::new(case.clone()))));
                tests.push(TestEntry {
                    name: case.name.clone(),
                    func,
                    module,
                    span: case.span,
                });
            }
            ProgramRoots::Tests(tests)
        }
    };

    // Instantiation order follows the worklist, which follows source order, so
    // two builds of the same commit produce identical output.
    while let Some((key, slot)) = m.queue.pop() {
        crate::profile::work(crate::profile::Work::FunctionsInstantiated, 1);
        // Out of the table while it is built, because building requests more.
        let mut func = std::mem::take(m.funcs.get_mut(slot));
        m.build(key, slot, &mut func);
        *m.funcs.get_mut(slot) = func;
    }
    let funcs = std::mem::take(&mut m.funcs);
    let shapes = Shapes {
        option: checked.known_types.get("Option").copied(),
        node: checked.node_con,
        ..shapes_of(&checked.tables, &m.module_paths)
    };
    let mut keys: Vec<(FuncIdx, Key)> =
        m.index.into_iter().map(|(key, slot)| (slot, key)).collect();
    keys.sort_unstable_by_key(|(slot, _)| *slot);
    let program = Program {
        instances: HashMap::default(),
        engine: m.engine,
        runtime_seeks: m.runtime_seeks,
        verified,
        funcs,
        roots: program_roots,
        descriptors: m.descriptors.into_values().collect(),
        desc_modules: m.desc_modules,
        desc_index: m.desc_index,
        cell_equal: m.cell_equal,
        shapes: std::sync::Arc::new(shapes),
        stylesheet: String::new(),
        inline_styles: false,
        inline_animations: false,
        themes: false,
        icons: false,
        tooltips: false,
        drawings: false,
        // `middle::chunks` is the only thing that fills this, and it runs after
        // inlining and dead-code elimination have settled which functions
        // there still are.
        chunks: Vec::new(),
        sites: AbortSites::default(),
        hosted: Hosted {
            request: checked.known_types.get("Request").copied(),
            response: checked.known_types.get("Response").copied(),
            js_implemented: m.js_implemented,
            synchronous: std::collections::BTreeSet::new(),
            exports,
            ui: false,
        },
    };
    let unfinished = Unfinished {
        checked,
        extracted,
        module_paths: m.module_paths,
        keys,
        wrappers: m.wrappers,
        // Only a test checks that the stylesheet holds every class `classify`
        // finds a name for.
        classes_checked: matches!(roots, Roots::Main(_) | Roots::Handed(_)),
    };
    (program, unfinished)
}

/// What [`run_unfinished`] leaves undone: what only a program that will be
/// compiled needs.
///
/// Each function's symbol and debug name, which are minted in the order the
/// functions were requested, so that the same program is named the same
/// whether it was finished at once or later. And the program's styles, asked
/// of the built functions.
pub struct Unfinished<'a> {
    checked: &'a Checked,
    extracted: Extracted<'a>,
    module_paths: Vec<String>,
    /// Each function's key, by slot. A started entry's wrapper has none.
    keys: Vec<(FuncIdx, Key)>,
    /// See [`Monomorphizer::wrapper`].
    wrappers: Vec<(FuncIdx, FuncIdx)>,
    /// Whether the stylesheet must hold every class `classify` finds a name
    /// for: a program that is not a test's.
    classes_checked: bool,
}

impl Unfinished<'_> {
    /// Names `program`'s functions and works out its styles.
    pub fn finish(self, program: &mut Program, diags: &Diagnostics) {
        let _phase = crate::profile::enter(crate::profile::Phase::Monomorphize);
        let Unfinished {
            checked,
            extracted,
            module_paths,
            keys,
            wrappers,
            classes_checked,
        } = self;
        let mut namer = Namer {
            checked,
            module_paths: &module_paths,
            names: HashMap::default(),
            module_symbols: HashMap::default(),
            mangled: HashMap::default(),
            taken: HashMap::default(),
        };
        for (slot, key) in &keys {
            crate::profile::work(crate::profile::Work::FunctionsNamed, 1);
            let (symbol, debug_name) = namer.name_of(key);
            let f = program.funcs.get_mut(*slot);
            f.symbol = symbol;
            f.debug_name = debug_name;
        }
        // The wrapper takes the entry's symbol, and the entry is renamed
        // ([`Monomorphizer::started`]).
        for (wrapper, entry) in wrappers {
            let entry = program.funcs.get_mut(entry);
            let symbol = entry.symbol.clone();
            let debug_name = format!("{}, building its host", entry.debug_name);
            entry.symbol.push_str("$withHost");
            let wrapper = program.funcs.get_mut(wrapper);
            wrapper.symbol = symbol;
            wrapper.debug_name = debug_name;
        }

        // What the program's styles are, and whether it has a theme at all.
        // Asked of the built functions rather than of the source, because a
        // library's unused styles are exactly what must not ship — and because
        // the two flags are about what the *artifact* can reach, which is what
        // dead-code elimination is about.
        //
        // One walk answers every question, and a program that doesn't hold
        // `ui/style` skips it: no style can reach it, even where a compilation
        // it shares with a user interface has the constructors.
        // Which elements a browser paints something on is asked here for the
        // same reason: a library's unused button must not put a rule in a sheet.
        let ui = crate::compiler::semantics::styles::UiTypes {
            style: extracted.style_con,
            theme: checked.theme_con,
            node: checked.node_con,
            role: checked.role_con,
        };
        let mut reached = crate::compiler::semantics::styles::Reached::default();
        // `ui/theme` and `ui/node` both import `ui/style`, so a program with
        // either has `Style` too.
        if ui.style.is_some() {
            // `ui/style`'s own functions are how a style becomes classes at
            // run time, and name none themselves.
            let style_module = checked
                .classify_fns
                .map(|[classify, ..]| checked.tables.fn_info(classify).module);
            let mut skipped: crate::hash::Set<FuncIdx> = crate::hash::Set::default();
            let mut classifiers = Vec::new();
            for (slot, key) in &keys {
                if let Key::Fn(f, _) = key {
                    let info = checked.tables.fn_info(*f);
                    if Some(info.module) == style_module {
                        skipped.insert(*slot);
                    }
                    if checked
                        .classify_fns
                        .is_some_and(|[a, b, c]| *f == a || *f == b || *f == c)
                    {
                        classifiers.push(*slot);
                    }
                }
            }
            let unchecked = match classes_checked {
                true => classifiers,
                false => Vec::new(),
            };
            for (slot, f) in program.funcs.entries_mut() {
                if let (FuncKind::Body(body), false) = (&mut f.kind, skipped.contains(&slot)) {
                    crate::profile::work(crate::profile::Work::FunctionsSurveyedForStyles, 1);
                    crate::compiler::semantics::styles::survey(
                        body,
                        ui,
                        extracted.style_sources,
                        &unchecked,
                        &mut reached,
                    );
                }
            }
        }

        // One function, one symbol — asked of the whole program, once, before
        // anything reads a symbol.
        //
        // Not of a program that failed: a build that stopped on a diagnostic
        // has functions that were requested and never named against anything,
        // and the person holding the errors is owed the errors rather than a
        // report about the compiler. A clean program's symbols are a claim
        // this pass makes, and this is where it is checked.
        if !diags.has_errors() {
            let clash = one_symbol_per_function(program.funcs.as_slice());
            invariant_with(clash.is_none(), || {
                clash.map_or_else(String::new, |clash| {
                    format!(
                        "`{}` names two functions — `{}` and `{}`. A symbol names exactly \
                         one body, so one of the two would silently answer the other's \
                         calls: the JavaScript emitter writes two declarations and keeps \
                         the second, and a native link binds every call to whichever \
                         definition the linker kept. Whatever mangled the two alike in \
                         `middle/monomorphize.rs::name_of` has to tell them apart",
                        clash.symbol, clash.first, clash.second
                    )
                })
            });
            #[cfg(debug_assertions)]
            crate::compiler::middle::cert::verify_program(program, "`monomorphize::finish`", true);
        }

        program.instances = keys
            .into_iter()
            .filter_map(|(slot, key)| match key {
                Key::Fn(f, targs) | Key::Sited(f, targs) => Some((slot, (f, targs))),
                _ => None,
            })
            .collect();
        // Merged here rather than by each caller, so that `buri build` and
        // `buri test` cannot disagree about what a program's styles are.
        program.stylesheet = crate::compiler::semantics::styles::stylesheet(
            extracted.styles,
            &reached.classes,
            reached.reset,
        );
        program.inline_styles = reached.inline;
        program.inline_animations = reached.inline_animations;
        program.themes = reached.themes;
        program.icons = reached.icons;
        program.tooltips = reached.reset.tooltip;
        program.drawings = reached.reset.drawing;
    }
}

/// Two functions that came out of this pass wearing one symbol.
struct SymbolClash<'a> {
    symbol: &'a str,
    /// The debug names of the two, in the order they were requested — module,
    /// owner and function name, which is what says *which* two they are.
    first: &'a str,
    second: &'a str,
}

/// The first pair of defined functions in `funcs` that share a symbol, if
/// there is one.
///
/// An intrinsic is excluded and only an intrinsic is: it defines nothing —
/// "the backend declares the runtime import and defines nothing"
/// (`backend/llvm/emit.rs`) — so two of them under one key are two names for
/// one runtime entry rather than two bodies fighting over a symbol. `Str`'s
/// `compare` is reached both inherently and through `Ordered` and is a live
/// example. `language::symbols` sweeps the corpus with the same exclusion, and
/// the two have to agree: this one is the invariant on every program the
/// toolchain ever compiles, and that one is the invariant on programs nobody
/// has run yet.
///
/// One pass and one table over the program's functions, keyed by borrowed
/// symbols, so it costs a hash of each symbol and no allocation.
/// The same claim, asked again after a later pass has minted symbols of its own.
///
/// `derives::run` is the one pass past this module that names functions; its
/// `$derive$…` prefix keeps it out of this pass's namespace by construction,
/// but "one symbol, one body" is a statement about the *program*, not about
/// either minter, so the pipeline asks once more when every minter has run.
pub(crate) fn assert_one_symbol_per_function(funcs: &[Func], after: &str) {
    let clash = one_symbol_per_function(funcs);
    invariant_with(clash.is_none(), || {
        clash.map_or_else(String::new, |clash| {
            format!(
                "`{}` names two functions after {after} — `{}` and `{}`. A symbol names exactly one body, so one of the two would silently answer the other's calls",
                clash.symbol, clash.first, clash.second
            )
        })
    });
}

fn one_symbol_per_function(funcs: &[Func]) -> Option<SymbolClash<'_>> {
    let mut seen: HashMap<&str, &str> =
        HashMap::with_capacity_and_hasher(funcs.len(), std::hash::BuildHasherDefault::default());
    funcs
        .iter()
        .filter(|func| !matches!(func.kind, FuncKind::Intrinsic(_) | FuncKind::Dropped))
        .find_map(|func| {
            let first = seen.insert(&func.symbol, &func.debug_name)?;
            Some(SymbolClash {
                symbol: &func.symbol,
                first,
                second: &func.debug_name,
            })
        })
}

#[derive(Clone, Copy)]
pub enum Roots<'a> {
    /// An entry the program starts by itself, handing it its host.
    Main(&'a Started),
    /// One or more entries a `js` file calls, each under its handler name,
    /// with its own arguments.
    Handed(&'a [(Handed<'a>, &'a str)]),
    Tests,
    /// The tests declared in these modules only. `buri test` monomorphizes each
    /// binary a batch of suites is divided into from the batch's one type check.
    TestsIn(&'a [String]),
}

/// An entry a `js` file calls.
#[derive(Clone, Copy)]
pub enum Handed<'a> {
    /// One that takes its platform's host first: a worker's `fetch(host,
    /// request)`.
    Hosted(&'a Started),
    /// One that takes no host, which the file calls as it is.
    Bare(FnId),
}

impl<'a> Monomorphizer<'a> {
    fn tables(&self) -> &Tables {
        &self.checked.tables
    }

    /// The function a program starts at.
    ///
    /// An entry that takes its platform's host, `main(host: NativeHost)`, is
    /// called by nobody who could pass one: the backend's epilogue calls a
    /// function of no arguments. So the host is built here, in a wrapper of no
    /// parameters that constructs it and calls the entry with it, and the
    /// wrapper takes the entry's symbol. Every backend keeps calling a
    /// host-less entry by the name it always had, and none of them knows a
    /// host exists.
    ///
    /// Building one is free: every field of a host type is a production struct
    /// with no fields of its own, from `platform/host`, whose methods the
    /// backend supplies. A field the program never binds is a value nothing
    /// calls, so none of its methods is ever requested.
    ///
    /// The wrapper is a [`Root`]: it takes nothing, because a [`Started`] entry
    /// takes its host alone.
    fn started(&mut self, entry: &Started) -> Root {
        let inner = self.wrapped(entry.func());
        let info = self.tables().fn_info(entry.func());
        let (span, ret) = (info.span, info.ret);
        let host = Self::host_value(entry.host(), span);
        let call = typed::Expr::new(
            ExprKind::CallFunc {
                func: inner,
                args: vec![host],
            },
            ret,
            span,
        );
        let root = Root::push(
            &mut self.funcs,
            Nullary {
                symbol: String::new(),
                debug_name: String::new(),
                locals: typed::Locals::new(),
                kind: FuncKind::Body(call),
                ret,
                span,
            },
        );
        self.wrappers.push((root.func(), inner));
        root
    }

    /// The function a `js` file calls: [`Monomorphizer::started`]'s wrapper,
    /// taking the parameters after the host as its own. A worker's
    /// `fetch(host, request)` is entered as `fetch(request)`.
    ///
    /// An entry with no host parameter is the function itself.
    fn handed(&mut self, entry: Handed) -> FuncIdx {
        let entry = match entry {
            Handed::Hosted(entry) => entry,
            Handed::Bare(f) => return self.request(Key::Fn(f, Vec::new())),
        };
        let (f, host) = (entry.func(), entry.host());
        let inner = self.wrapped(f);
        let info = self.tables().fn_info(f).clone();
        let span = info.span;
        let rest: typed::Locals = info
            .params
            .iter()
            .skip(1)
            .map(|p| typed::Local {
                name: Name::new(&p.name),
                ty: p.ty,
                span: p.span,
            })
            .collect();
        let forwarded: Vec<typed::Expr> = rest
            .entries()
            .map(|(i, l)| typed::Expr::new(ExprKind::Local(i), l.ty, span))
            .collect();
        let mut args = vec![Self::host_value(host, span)];
        args.extend(forwarded);
        let call = typed::Expr::new(ExprKind::CallFunc { func: inner, args }, info.ret, span);
        let wrapper = self.funcs.push(Func {
            symbol: String::new(),
            debug_name: String::new(),
            params: rest.ids().collect(),
            locals: rest,
            kind: FuncKind::Body(call),
            ret: info.ret,
            desc: None,
            env: false,
            span,
        });
        self.wrappers.push((wrapper, inner));
        wrapper
    }

    /// Queues entry `f`, whose wrapper will take its symbol: the entry's is
    /// its own with `$withHost` after it ([`Unfinished::finish`]).
    fn wrapped(&mut self, f: FnId) -> FuncIdx {
        // The entry is the first function requested, so it is not in `index`.
        self.request(Key::Fn(f, Vec::new()))
    }

    /// A value of `host`: each field its production struct, built with no
    /// fields.
    fn host_value(host: &Host, span: Span) -> typed::Expr {
        let fields: Vec<typed::Expr> = host
            .fields()
            .iter()
            .map(|&con| {
                typed::Expr::new(
                    ExprKind::StructLit {
                        con,
                        targs: Vec::new(),
                        fields: Vec::new(),
                    },
                    Ty::con(con, []),
                    span,
                )
            })
            .collect();
        typed::Expr::new(
            ExprKind::StructLit {
                con: host.con(),
                targs: Vec::new(),
                fields,
            },
            Ty::con(host.con(), []),
            span,
        )
    }

    /// The slot of `key`'s function, queued to be built the first time it is
    /// asked for. Its symbol comes later ([`Unfinished::finish`]).
    fn request(&mut self, key: Key) -> FuncIdx {
        if let Some(i) = self.index.get(&key) {
            return *i;
        }
        if self.funcs.len() == self.funcs.capacity() {
            crate::profile::work(crate::profile::Work::FunctionRowsMoved, self.funcs.len());
        }
        let slot = self.funcs.push(Func {
            span: self.span_of(&key),
            ..Func::default()
        });
        self.index.insert(key.clone(), slot);
        self.queue.push((key, slot));
        slot
    }

    /// Where `key`'s function was declared.
    fn span_of(&self, key: &Key) -> Span {
        match key {
            Key::Fn(f, _) | Key::Sited(f, _) => self.tables().fn_info(*f).span,
            Key::CtxCtor(c, _) => self.tables().ctx_decl(*c).span,
            Key::Test(_, case) => case.span,
            Key::Derived { .. } | Key::DerivedItems { .. } | Key::DerivedInto { .. } => Span::NONE,
        }
    }
}

impl Namer<'_> {
    fn tables(&self) -> &Tables {
        &self.checked.tables
    }

    /// `key`'s symbol and debug name.
    ///
    /// `&mut` because minting an instantiation's symbol records it: the
    /// six-character hash below is only unique until it isn't, and
    /// [`Namer::instantiation`] needs to know what it has already handed out
    /// to widen the two that meet.
    fn name_of(&mut self, key: &Key) -> (String, String) {
        match key {
            Key::Fn(f, targs) | Key::Sited(f, targs) => {
                let (base, debug) = match self.names.get(f) {
                    Some(named) => named.clone(),
                    None => {
                        let named = self.base_name(*f);
                        self.names.insert(*f, named.clone());
                        named
                    }
                };
                let mut symbol = if targs.is_empty() {
                    base
                } else {
                    self.instantiation(&base, targs)
                };
                // No identifier holds a `$`, so no function spells this.
                if let Key::Sited(..) = key {
                    symbol.push_str("$at");
                }
                (symbol, debug)
            }
            Key::CtxCtor(c, _) => {
                let info = self.tables().ctx_decl(*c);
                // Qualified with the declaring module, for the reason the arm
                // above is: a `context` name is a *module-local* name, so two
                // modules that each write `context Fixture { ... }` declare
                // two different types with two different constructors.
                // Unqualified, both landed on `ctx$Fixture` and one definition
                // answered to the other's calls — one body per symbol is the
                // whole of what a symbol is for.
                //
                // The symptom was not a wrong answer but a spectacular one:
                // inlining empties the smaller of the two constructors into
                // its callers, `dce` marks the emptied one unbuilt, the
                // backend emits an abort under the shared symbol, and the
                // other module's every test dies on "this function was never
                // built".
                //
                // Both ways a program comes to hold two of them were broken,
                // and only one of the two was ever reported: two `testing`
                // surfaces in one suite's closure, on either backend, and one
                // test source per package in the binary `commands/test.rs`'s
                // `run_batch` builds for `buri test //a //b` — which is native
                // only, because `--output=` does not batch. That is what made
                // the reported half so hard to see: each package alone passed,
                // JavaScript passed, and a *second* run of the failing command
                // passed too, since the suite that did pass is cached by then
                // and one fresh suite does not batch.
                // `repositories/testing/same_named_contexts` is both shapes,
                // and `language::symbols` is the invariant under them.
                //
                // `$ctx$` rather than a bare `ctx$` prefix so that no ordinary
                // function can spell it: an identifier holds no `$`, and
                // `sanitize` maps a method owner's `.` to `_`, so
                // `m$ctx$Fixture` is reachable only from here.
                let module = self
                    .module_paths
                    .get(info.module.index())
                    .cloned()
                    .unwrap_or_else(|| "core".into());
                let symbol = format!(
                    "{}$ctx${}",
                    module.replace(['/', '.'], "_").replace("//", ""),
                    info.name
                );
                (sanitize(&symbol), format!("{module}:{}", info.name))
            }
            Key::Test(i, case) => {
                // Qualified with the declaring module, because a debug name is
                // what `lower::unit_module` reads a codegen unit out of and a
                // test's title is arbitrary prose: `test "parses a: b"` put its
                // body in a unit called `a`. The module prefix is the first
                // colon, so a title's own punctuation is past the split.
                let module = self
                    .module_paths
                    .get(case.module.index())
                    .cloned()
                    .unwrap_or_else(|| "core".into());
                (format!("test${i}"), format!("{module}:{}", case.name))
            }
            Key::Derived {
                derive,
                ty,
                ctx,
                unbounded,
            } => self.derived_name(*derive, *ty, *ctx, "", *unbounded),
            Key::DerivedItems {
                derive,
                elem,
                ctx,
                unbounded,
            } => self.derived_name(*derive, *elem, *ctx, "$items", *unbounded),
            Key::DerivedInto {
                derive,
                ty,
                ctx,
                unbounded,
            } => self.derived_name(*derive, *ty, *ctx, "$into", *unbounded),
        }
    }

    /// A declaration's symbol with no instantiation tag, and its debug name.
    fn base_name(&mut self, f: FnId) -> (String, String) {
        let checked = self.checked;
        let info = checked.tables.fn_info(f);
        let module = self
            .module_paths
            .get(info.module.index())
            .map_or("core", String::as_str);
        let owner = info.self_ty.map(|c| checked.tables.tycon(c).name.as_str());
        let mut debug = String::with_capacity(
            module
                .len()
                .saturating_add(info.name.len())
                .saturating_add(32),
        );
        debug.push_str(module);
        debug.push(':');
        if let Some(o) = owner {
            debug.push_str(o);
            debug.push('.');
        }
        debug.push_str(&info.name);
        // The whole path, file name and all. It is the module's
        // canonical path, which is the file — a repository module has
        // two spellings and only one identity — and taking `lib.buri`
        // off it would collide: `//lib/a.buri` and `//lib/a/lib.buri`
        // are two modules that may both exist (see the
        // `a_module_beside_a_package_of_its_name` case), and two
        // functions on one symbol is a miscompile.
        //
        // `module$Owner_name`, every character [`sanitize`] would
        // replace replaced as it is written, so the path's `/` and `.`
        // and the owner's `.` all come out as `_`.
        let mut symbol = String::with_capacity(debug.len());
        symbol.push_str(
            self.module_symbols
                .entry(info.module.index())
                .or_insert_with(|| sanitize(module)),
        );
        symbol.push('$');
        if let Some(o) = owner {
            push_symbol(&mut symbol, o);
            symbol.push('_');
        }
        push_symbol(&mut symbol, &info.name);
        (symbol, debug)
    }

    /// The symbol for one instantiation of `base`, tagged by the type
    /// arguments it was instantiated at.
    ///
    /// The tag is [`TAG_DIGITS`] base-36 digits of a 64-bit hash, and six
    /// digits is a *tag* rather than an identity: 36^6 is 2.18e9 values, so by
    /// the birthday bound two instantiations of one function land on one tag
    /// with probability about n² / (2 × 36^6) — one in 435,000 at a hundred
    /// instantiations of a single generic, one in 4,400 at a thousand, one in
    /// forty-four at ten thousand, and better than even odds at 55,000.
    /// (Measured, not only derived: over pseudorandom type-argument renderings
    /// the first collision arrives at 61,000 on average against the 58,000 a
    /// uniform hash predicts, so the digits are as good as random and no
    /// better.) Ten thousand instantiations of *one* generic is a program
    /// nobody has written yet — the worked monorepo's busiest generic is
    /// `ui/signal`'s `signal`, at 55 — and a program somebody can write, and
    /// what it would have got is two bodies under one symbol: the miscompile
    /// `language::symbols` exists about.
    ///
    /// So the tag is widened rather than trusted: an instantiation that lands
    /// on a tag another already holds takes [`WIDE_DIGITS`] digits instead —
    /// 36^12, about 62 of the hash's 64 bits, where the same ten thousand
    /// instantiations collide with probability 1e-11. Widening only the second
    /// arrival keeps every symbol a build already emitted, which is the point:
    /// a symbol is a `codegen` cache key and a golden file, and a width change
    /// rewrites every one of them for a hazard that is rare by construction.
    ///
    /// Not a counter, for the reason `language::symbols` gives about context
    /// constructors: the wide tag is derived from the same type arguments the
    /// short one is, so it is the same symbol on every machine and after any
    /// rename. Which of the two colliding instantiations is the wide one does
    /// follow the order they were reached in, and that order is deterministic
    /// for a commit — `run` says why — so two builds of one program still
    /// agree.
    ///
    /// A residual 62-bit collision is not handled here and is not silent:
    /// [`one_symbol_per_function`] is the check that no two bodies left this
    /// pass wearing one name, whatever the reason.
    ///
    /// The tag hashes the type arguments' `Debug` form, `[a, b]`, with each
    /// argument's spelling rendered once per program.
    fn instantiation(&mut self, base: &str, targs: &[Ty]) -> String {
        let mut hash = fnv1a(FNV1A, b"[");
        for (k, t) in targs.iter().enumerate() {
            if k > 0 {
                hash = fnv1a(hash, b", ");
            }
            if !self.mangled.contains_key(t) {
                let spelled = format!("{:?}", Mangled(t, &self.checked.tables, self.module_paths));
                self.mangled.insert(*t, spelled);
            }
            hash = fnv1a(
                hash,
                self.mangled.get(t).map_or("", String::as_str).as_bytes(),
            );
        }
        instantiation_symbol_hashed(&mut self.taken, base, fnv1a(hash, b"]"))
    }
}

/// [`Monomorphizer::instantiation`], as the two things it is about: the
/// symbols handed out so far, and the one being minted. A free function so
/// that a test can hand it a pair of type arguments that *do* collide —
/// finding two the six-digit tag cannot tell apart takes about sixty thousand
/// tries, and a test that has two of them in hand should not need a whole
/// checked program around it to use them.
///
/// What is remembered against each symbol is the whole 64-bit hash rather than
/// the type arguments that produced it: a rendering of type arguments is
/// unbounded — a nested generic renders to a paragraph — and a table of them
/// for every instantiation in the program is memory the pass has no other use
/// for. Two renderings equal in all 64 bits and different in fact would be
/// read here as one instantiation asked for twice; that is 2^-64, and
/// [`one_symbol_per_function`] is what happens if it ever comes up.
#[cfg(test)]
fn instantiation_symbol(taken: &mut HashMap<String, u64>, base: &str, targs: &str) -> String {
    instantiation_symbol_hashed(taken, base, fnv1a(FNV1A, targs.as_bytes()))
}

/// [`instantiation_symbol`], given the type arguments' hash.
fn instantiation_symbol_hashed(taken: &mut HashMap<String, u64>, base: &str, hash: u64) -> String {
    let mut symbol = format!("{base}${}", base36(hash, TAG_DIGITS));
    // One name, one tag and the *same* type arguments is not a hash collision:
    // `request` answers a repeated instantiation out of `index` long before
    // this, so it would mean two different functions are mangling to one name.
    // Widening would paper over a naming bug, so only a different hash widens,
    // and the check at the end of `run` says the rest out loud.
    if taken.get(&symbol).is_some_and(|seen| *seen != hash) {
        symbol = format!("{base}${}", base36(hash, WIDE_DIGITS));
    }
    taken.insert(symbol.clone(), hash);
    symbol
}

impl Monomorphizer<'_> {
    fn build(&mut self, key: Key, slot: FuncIdx, f: &mut Func) {
        self.site_module = match &key {
            Key::Fn(id, _) => Some(self.checked.tables.fn_info(*id).module.index()),
            Key::Test(_, case) => Some(case.module.index()),
            _ => None,
        }
        .filter(|m| self.standard.get(*m) != Some(&true));
        self.site_in_test = matches!(key, Key::Test(..));
        self.upsert_here = self.site_module.is_some() || self.site_in_test;
        match key {
            Key::Sited(id, targs) => {
                self.build_fn(id, targs, f);
                let span = f.span;
                let site = f.locals.push(typed::Local {
                    name: Name::new("__site"),
                    ty: self.tables().prim(Prim::I64),
                    span,
                });
                f.params.push(site);
                let body = f.take_body();
                let at = typed::Expr::new(
                    ExprKind::Intrinsic {
                        name: Name::new("test.at"),
                        targs: Box::default(),
                        args: vec![typed::Expr::new(
                            ExprKind::Local(site),
                            self.tables().prim(Prim::I64),
                            span,
                        )],
                    },
                    Ty::UNIT,
                    span,
                );
                let ty = body.as_ref().map_or(Ty::UNIT, |b| b.ty);
                f.set_body(typed::Expr::new(
                    ExprKind::Block {
                        stmts: vec![typed::Stmt::Expr(at)],
                        tail: body.map(Box::new),
                    },
                    ty,
                    span,
                ));
            }
            Key::Fn(id, targs) => {
                if let Some(key) = self.runtime_seek(id, &targs) {
                    self.runtime_seeks.push((slot, key.to_string()));
                }
                self.build_fn(id, targs, f);
                if f.body().is_some() && self.engine_answers(id) {
                    let key = self.runtime_key(self.checked.tables.fn_info(id));
                    self.engine.push((slot, key));
                }
            }
            Key::CtxCtor(_, ctor) => {
                let checked = self.checked;
                let body =
                    (checked.bodies.get(&ctor)).or_ice("a checked context has a constructor body");
                let expr = self.rewrite_body(body, &[]);
                f.params = body.params.clone();
                f.locals = std::mem::take(&mut self.locals);
                f.ret = expr.ty;
                f.set_body(expr);
            }
            Key::Test(_, case) => {
                let checked = self.checked;
                let body = (checked.bodies.get(&case.func)).or_ice("a checked test has a body");
                let rewritten = self.rewrite_body(body, &[]);
                let expr = self.leaving(slot, rewritten);
                // No parameters, which is what makes a test a `Root`: a
                // `test` block declares none, so its body binds none.
                f.locals = std::mem::take(&mut self.locals);
                f.ret = expr.ty;
                f.set_body(expr);
            }
            Key::Derived {
                derive,
                ty,
                ctx,
                unbounded,
            } => self.build_derived(derive, ty, ctx, unbounded, slot, f),
            Key::DerivedItems {
                derive,
                elem,
                ctx,
                unbounded,
            } => self.build_derived_items(derive, elem, ctx, unbounded, slot, f),
            Key::DerivedInto {
                derive,
                ty,
                ctx,
                unbounded,
            } => self.build_derived_into(derive, ty, ctx, unbounded, slot, f),
        }
    }

    /// A `test` body, with the runner's end-of-block hook after it.
    ///
    /// `buri_rt_test_leave()` is the other half of `platform/effect/testing`'s
    /// fault plan: *a fault whose call never happens fails the test*, which is a
    /// claim only something that outlives the block can check. Its twin
    /// `buri_rt_test_enter` is emitted by the two native test entry points
    /// instead, and the asymmetry is the difference between the two questions —
    /// `enter` answers *whether to run this block*, which is the runner's
    /// protocol and belongs where the blocks are called from, and this is the
    /// *program's* rule about what the block promised, which belongs to the
    /// block. Putting it here is also what gives all three backends one
    /// implementation: the JavaScript generator reads the same tree.
    ///
    /// A block that aborts never reaches the hook, which is the order a reader
    /// wants: the failed assertion is the failure, and an unused plan is a
    /// consequence of stopping early rather than a second complaint.
    fn leaving(&self, slot: FuncIdx, body: typed::Expr) -> typed::Expr {
        let span = body.span;
        let leave = self.hook("test.leave", Ty::UNIT, span);
        // And then: is there another order to try? `TestTasks.everyOrder` runs
        // the body once per completion order, and this is where a rerun
        // happens — the block calls **itself**, in tail position, so a rerun is
        // an ordinary self-call that `middle::tail_calls` turns into a jump.
        //
        // A self-call rather than a loop this pass builds, and a loop here
        // rather than one in the three places blocks are called from. The
        // second choice is `test.leave`'s and for its reason: the two native
        // entry points are hand-written machine code and the JavaScript one is
        // a string, so a rerun spelled there would be three implementations of
        // one rule. The first is because `ExprKind::Loop` is `tail_calls`'
        // shape — it rebinds a function's parameters and is entered from
        // outside — and a `test` block has no parameters to rebind, so the
        // honest spelling of "run it again" is the call the language already
        // has.
        //
        // The order of the two is the order a reader wants: *did this run keep
        // what it promised* is asked of the run that just ended, and only a run
        // that kept it goes round again.
        let again = typed::Expr::new(
            ExprKind::CallFunc {
                func: slot,
                args: Vec::new(),
            },
            Ty::UNIT,
            span,
        );
        let replay = typed::Expr::new(
            ExprKind::If {
                cond: Box::new(self.hook("test.replay", self.tables().prim(Prim::Bool), span)),
                then: Box::new(again),
                else_: Box::new(typed::Expr::new(ExprKind::Unit, Ty::UNIT, span)),
            },
            Ty::UNIT,
            span,
        );
        typed::Expr::new(
            ExprKind::Block {
                stmts: vec![typed::Stmt::Expr(body), typed::Stmt::Expr(leave)],
                tail: Some(Box::new(replay)),
            },
            Ty::UNIT,
            span,
        )
    }

    /// Where a call that asserts was written ([`assertion_site`]), when it was
    /// written outside the standard library.
    fn site_of(&mut self, callee: FnId, span: Span) -> Option<u64> {
        let here = self.site_module?;
        let module = self.checked.tables.fn_info(callee).module.index();
        // Every function user code can call there has a body to hand the
        // site on; the runtime-backed ones are private to their module.
        if self.asserting.get(module) != Some(&true) {
            return None;
        }
        let tree = self.trees.get(here)?;
        let calls = self.calls.entry(here).or_insert_with(|| {
            let mut calls: Vec<(u32, u32, u32)> = (0..tree.nodes().len() as u32)
                .filter(|&i| tree.kind(flat::ExprId(i)) == flat::Kind::Call)
                .map(|i| {
                    (
                        tree.span(flat::ExprId(i)).start,
                        tree.span(flat::ExprId(i)).end,
                        i,
                    )
                })
                .collect();
            calls.sort_unstable();
            calls
        });
        // The call's node in the tree, which a comment or a blank line does
        // not move: a build kept across such an edit still names it.
        let token = calls
            .binary_search_by_key(&(span.start, span.end), |&(start, end, _)| (start, end))
            .ok()
            .and_then(|at| calls.get(at))
            .map(|&(_, _, node)| node);
        token.and_then(|token| {
            if self.site_in_test {
                Some(u64::from(token))
            } else {
                (self.module_paths.get(here)).map(|path| assertion_site(path, token))
            }
        })
    }

    /// A site as the trailing argument of a [`Key::Sited`] call.
    fn site_arg(&self, site: u64, span: Span) -> typed::Expr {
        typed::Expr::new(
            ExprKind::Int(typed::Magnitude::new(u128::from(site)), false),
            self.tables().prim(Prim::I64),
            span,
        )
    }

    /// One of the two runner hooks around a `test` body.
    ///
    /// Neither is produced by a Buri declaration — both runtime tables say so —
    /// so this is where their argument list is written down, once for the two of
    /// them. It is empty: the runtime knows which block is running from
    /// `buri_rt_test_enter`, and a body that doesn't hold its place in the
    /// binary compiles to the same code whichever suites share the binary.
    fn hook(&self, name: &str, ret: Ty, span: crate::diagnostics::Span) -> typed::Expr {
        typed::Expr::new(
            ExprKind::Intrinsic {
                name: Name::new(name),
                targs: Box::default(),
                args: Vec::new(),
            },
            ret,
            span,
        )
    }

    fn build_fn(&mut self, id: FnId, targs: Vec<Ty>, f: &mut Func) {
        let checked = self.checked;
        let info = checked.tables.fn_info(id);
        // Checking gives every function a build reaches its body, so one
        // without is an operation the runtime supplies.
        let extracted = self.extracted;
        let Some(body) = extracted.bodies.get(&id) else {
            let key = self.intrinsic_key(info, &targs);
            // The instantiated parameter types, which only the descriptor
            // choice below reads. They used to live on `Func` as a second
            // vector parallel to `params`, filled on this path and left empty
            // on the body path, and nothing outside this function read them.
            let param_types: Vec<Ty> = info
                .params
                .iter()
                .map(|p| self.sub(&p.ty, &targs))
                .collect();
            let locals: typed::Locals = info
                .params
                .iter()
                .map(|p| typed::Local {
                    name: Name::new(&p.name),
                    ty: self.sub(&p.ty, &targs),
                    span: p.span,
                })
                .collect();
            let ret = self.sub(&info.ret, &targs);
            // A body-less declaration in a platform's `platform.buri`, a
            // repository's or a bundled one's, is its `js` file's to
            // implement: the parser refuses one anywhere else outside the
            // standard library.
            let module = self.module_paths.get(info.module.index());
            let is_js_impl = module.is_some_and(|m| {
                m.starts_with("//") || crate::compiler::standard_library::is_bundled_platform(m)
            });
            if is_js_impl {
                self.js_implemented.insert(key.clone());
            }
            if is_js_impl && self.ty_has_invariant(ret) {
                // Keep the raw JS crossing intrinsic under an internal slot and
                // wrap the public slot with a runtime invariant guard (which
                // also rejects proof-only invariants at the untrusted boundary).
                let span = f.span;
                let raw_params: Vec<LocalId> = locals.ids().collect();
                let raw_slot = self.funcs.len();
                let raw_symbol = format!("{}$raw_{raw_slot}", f.symbol);
                let raw_idx = self.funcs.push(Func {
                    symbol: raw_symbol.clone(),
                    debug_name: raw_symbol,
                    params: raw_params.clone(),
                    locals: locals.clone(),
                    kind: FuncKind::Intrinsic(key),
                    ret,
                    desc: None,
                    env: false,
                    span,
                });
                let guard_fn = self.invariant_guard_fn(ret, span);
                let call_args: Vec<typed::Expr> = raw_params
                    .iter()
                    .map(|&pid| {
                        let pty = locals.get(pid).ty;
                        typed::Expr::new(ExprKind::Local(pid), pty, span)
                    })
                    .collect();
                let raw_call = typed::Expr::new(
                    ExprKind::CallFunc {
                        func: raw_idx,
                        args: call_args,
                    },
                    ret,
                    span,
                );
                let mut wrapper_locals = locals;
                let res_local = wrapper_locals.push(typed::Local {
                    name: Name::new("$res"),
                    ty: ret,
                    span,
                });
                let body_expr = typed::Expr::new(
                    ExprKind::Block {
                        stmts: vec![
                            typed::Stmt::Let {
                                pattern: typed::Pattern {
                                    kind: PatKind::Bind {
                                        local: res_local,
                                        sub: None,
                                    },
                                    ty: ret,
                                    span,
                                },
                                value: raw_call,
                                span,
                            },
                            typed::Stmt::Expr(typed::Expr::new(
                                ExprKind::CallFunc {
                                    func: guard_fn,
                                    args: vec![typed::Expr::new(
                                        ExprKind::Local(res_local),
                                        ret,
                                        span,
                                    )],
                                },
                                Ty::UNIT,
                                span,
                            )),
                        ],
                        tail: Some(Box::new(typed::Expr::new(
                            ExprKind::Local(res_local),
                            ret,
                            span,
                        ))),
                    },
                    ret,
                    span,
                );
                f.params = raw_params;
                f.locals = wrapper_locals;
                f.ret = ret;
                f.set_body(body_expr);
                return;
            }
            f.kind = FuncKind::Intrinsic(key.clone());
            f.params = locals.ids().collect();
            f.locals = locals;
            f.ret = ret;
            // Rendered through a hand-written `Show` where the value's type
            // reaches one, rather than walked by shape (#258).
            if self.report_through_show(f, &key) {
                return;
            }
            // A cell write takes the value last.
            let written = param_types
                .last()
                .filter(|_| CELL_WRITE_KEYS.contains(&key.as_str()));
            if let Some(&t) = written {
                self.cell_through_equal(t);
            }
            let reported = param_types
                .get(2)
                .or_else(|| param_types.get(1))
                .filter(|_| key == "testing_assert.report" || key == "testing_assert.failExpected");
            if let Some(&t) = reported {
                let desc = self.descriptor(&t);
                f.desc = Some(desc);
            }
            // A reactive **cell**'s value type. `ui/signal`'s rule is that
            // writing a value equal to the one a cell holds re-runs nothing,
            // and `==` is structural (SPEC 7.2) — so a runtime holding the cell
            // as bytes cannot decide it, and what it is handed instead is a
            // comparison at the type. `middle::derives` generates that from a
            // descriptor, and a cell's `T` reaches no `derive` call site of its
            // own, so this is where the descriptor comes from. The value is the
            // last parameter at both keys: `signal(self, initial: T)` and
            // `write(self, id: Int, value: T)`.
            let held = param_types
                .last()
                .filter(|_| CELL_VALUE_KEYS.contains(&key.as_str()));
            if let Some(&t) = held {
                let desc = self.descriptor(&t);
                f.desc = Some(desc);
            }
            // `json.decode` is the one operation whose subject is in neither a
            // parameter nor the receiver: it is asked for a `T` and handed a
            // `Json`. `T` is the first type argument, and the descriptor of it
            // is the whole of what the runtime needs to read one.
            if let Some(&t) = targs.first().filter(|_| key == "json.decode") {
                let desc = self.descriptor(&t);
                f.desc = Some(desc);
            }
            return;
        };
        let mut expr = self.rewrite_body(body, &targs);
        let is_external = self.external_entries.contains(&id);
        if !self.verified_active || is_external {
            expr = self.wrap_requires_guards(id, body, &targs, expr, is_external);
        }
        if is_external {
            expr = self.wrap_param_invariant_guards(body, expr);
        }
        // An entry's `js` file reads its answer by this type.
        let ret = self.sub(&info.ret, &targs);
        f.params = body.params.clone();
        f.locals = std::mem::take(&mut self.locals);
        f.ret = ret;
        f.set_body(expr);
    }

    /// Prepends dev runtime traps for executable `requires` clauses on `id`.
    /// On external entrypoints, proof-only `requires` clauses (`forall`,
    /// `ghost` fields) cannot be enforced at runtime and are rejected.
    fn wrap_requires_guards(
        &mut self,
        id: FnId,
        body: &typed::Body,
        targs: &[Ty],
        inner: typed::Expr,
        is_external: bool,
    ) -> typed::Expr {
        let Some(contracts) = self.checked.fn_contracts.get(&id) else {
            return inner;
        };
        let mut param_map = HashMap::default();
        for (&src, &dst) in contracts.params.iter().zip(body.params.iter()) {
            param_map.insert(src, dst);
        }
        let mut stmts = Vec::new();
        for req in &contracts.requires {
            if expr_is_proof_only(&self.checked.tables, &req.expr) {
                if is_external {
                    self.report_proof_only_boundary(req.span, "requires");
                }
                continue;
            }
            let cond = self.rewrite_contract_expr(&req.expr, &contracts.locals, &param_map, targs);
            stmts.push(typed::Stmt::Expr(contract_guard_if(
                cond,
                "contract.requires",
                req.span,
            )));
        }
        if stmts.is_empty() {
            return inner;
        }
        let ty = inner.ty;
        let span = inner.span;
        typed::Expr {
            kind: ExprKind::Block {
                stmts,
                tail: Some(Box::new(inner)),
            },
            ty,
            span,
        }
    }

    #[cold]
    #[inline(never)]
    fn report_proof_only_boundary(&mut self, span: Span, kind: &str) {
        let mut d = Diagnostic::templated("verification-failed", span);
        d.bind(
            "obligation",
            format!(
                "external entrypoint cannot enforce proof-only `{kind}` clause at runtime \
                 (`forall` and `ghost` fields are erased)"
            ),
        );
        self.diags.push(d);
    }

    /// Rewrites a contract expression whose locals live in `src_locals` into
    /// the current function's `self.locals` arena and monomorphizes it.
    fn rewrite_contract_expr(
        &mut self,
        expr: &typed::Expr,
        src_locals: &typed::Locals,
        base_map: &HashMap<LocalId, LocalId>,
        targs: &[Ty],
    ) -> typed::Expr {
        let mut map = base_map.clone();
        for (src_id, local) in src_locals.entries() {
            map.entry(src_id).or_insert_with(|| {
                self.locals.push(typed::Local {
                    name: local.name,
                    ty: self.sub(&local.ty, targs),
                    span: local.span,
                })
            });
        }
        let mut cloned = expr.clone();
        remap_expr_locals(&mut cloned, &map);
        let prev = self.in_contract_guard;
        self.in_contract_guard = true;
        let out = self.rewrite(&cloned, targs);
        self.in_contract_guard = prev;
        out
    }

    /// Prepends runtime traps for executable struct `invariant` clauses on
    /// parameters (and nested structs, enums, tuples, arrays, and maps) of an
    /// external entrypoint.
    fn wrap_param_invariant_guards(
        &mut self,
        body: &typed::Body,
        inner: typed::Expr,
    ) -> typed::Expr {
        let mut stmts = Vec::new();
        for &param in &body.params {
            let local = self.locals.get(param);
            let (pty, span) = (local.ty, local.span);
            if self.ty_has_invariant(pty) {
                let guard_fn = self.invariant_guard_fn(pty, span);
                let call = typed::Expr::new(
                    ExprKind::CallFunc {
                        func: guard_fn,
                        args: vec![typed::Expr::new(ExprKind::Local(param), pty, span)],
                    },
                    Ty::UNIT,
                    span,
                );
                stmts.push(typed::Stmt::Expr(call));
            }
        }
        if stmts.is_empty() {
            return inner;
        }
        let ty = inner.ty;
        let span = inner.span;
        typed::Expr {
            kind: ExprKind::Block {
                stmts,
                tail: Some(Box::new(inner)),
            },
            ty,
            span,
        }
    }

    /// Whether `ty` carries a struct invariant directly or transitively through
    /// struct fields, enum variant payloads, arrays, or tuples.
    fn ty_has_invariant(&self, ty: Ty) -> bool {
        self.ty_has_invariant_seen(ty, &mut crate::hash::Set::default())
    }

    fn ty_has_invariant_seen(&self, ty: Ty, seen: &mut crate::hash::Set<Ty>) -> bool {
        match ty.kind() {
            TyKind::Array(elem) => self.ty_has_invariant_seen(*elem, seen),
            TyKind::Tuple(elems) => elems.iter().any(|e| self.ty_has_invariant_seen(*e, seen)),
            TyKind::Con(con, args) => {
                if self.checked.struct_invariants.contains_key(con) {
                    return true;
                }
                if !seen.insert(ty) {
                    return false;
                }
                match &self.checked.tables.tycon(*con).def {
                    TyDef::Struct { fields, .. } => fields.iter().any(|f| {
                        !f.ghost && self.ty_has_invariant_seen(self.sub(&f.ty, args), seen)
                    }),
                    TyDef::Enum { variants } => variants.iter().any(|v| {
                        v.fields
                            .iter()
                            .any(|f| self.ty_has_invariant_seen(self.sub(&f.ty, args), seen))
                    }),
                    TyDef::Prim(_) => false,
                }
            }
            _ => false,
        }
    }

    /// Returns (creating if needed) a helper function `fn(v: ty): ()` that
    /// checks all runtime `invariant` clauses reachable from `v` at an
    /// external entrypoint. Memoized by `ty` so recursive types terminate.
    fn invariant_guard_fn(&mut self, ty: Ty, span: Span) -> FuncIdx {
        if let Some(&idx) = self.inv_guards.get(&ty) {
            return idx;
        }
        let slot = self.funcs.len();
        let symbol = format!("buri$inv_guard_{slot}");
        let idx = self.funcs.push(Func {
            symbol: symbol.clone(),
            debug_name: symbol,
            params: Vec::new(),
            locals: typed::Locals::new(),
            kind: FuncKind::Body(typed::Expr::new(ExprKind::Unit, Ty::UNIT, span)),
            ret: Ty::UNIT,
            desc: None,
            env: false,
            span,
        });
        self.inv_guards.insert(ty, idx);

        let saved_locals = std::mem::take(&mut self.locals);
        let param = self.locals.push(typed::Local {
            name: Name::new("$v"),
            ty,
            span,
        });
        let body = match ty.kind() {
            TyKind::Array(elem) => {
                let elem = *elem;
                let elem_guard = self.invariant_guard_fn(elem, span);
                let loop_fn = self.array_invariant_loop_fn(ty, elem, elem_guard, span);
                let int_ty = self.tables().prim(Prim::I64);
                let zero =
                    typed::Expr::new(ExprKind::Int(typed::Magnitude::new(0), false), int_ty, span);
                typed::Expr::new(
                    ExprKind::CallFunc {
                        func: loop_fn,
                        args: vec![typed::Expr::new(ExprKind::Local(param), ty, span), zero],
                    },
                    Ty::UNIT,
                    span,
                )
            }
            TyKind::Tuple(elems) => {
                let elems = elems.to_vec();
                let mut stmts = Vec::new();
                for (i, ety) in elems.into_iter().enumerate() {
                    if !self.ty_has_invariant(ety) {
                        continue;
                    }
                    let guard_fn = self.invariant_guard_fn(ety, span);
                    let proj = typed::Expr::new(
                        ExprKind::TupleIndex {
                            base: Box::new(typed::Expr::new(ExprKind::Local(param), ty, span)),
                            index: FieldId::declared(i),
                        },
                        ety,
                        span,
                    );
                    stmts.push(typed::Stmt::Expr(typed::Expr::new(
                        ExprKind::CallFunc {
                            func: guard_fn,
                            args: vec![proj],
                        },
                        Ty::UNIT,
                        span,
                    )));
                }
                typed::Expr::new(
                    ExprKind::Block {
                        stmts,
                        tail: Some(Box::new(typed::Expr::new(ExprKind::Unit, Ty::UNIT, span))),
                    },
                    Ty::UNIT,
                    span,
                )
            }
            TyKind::Con(con, args) => {
                let con = *con;
                let args = args.to_vec();
                match &self.checked.tables.tycon(con).def {
                    TyDef::Struct { fields, .. } => {
                        let checked_fields: Vec<(FieldId, Ty)> = fields
                            .entries()
                            .filter(|(_, f)| !f.ghost)
                            .map(|(fid, f)| (fid, self.sub(&f.ty, &args)))
                            .filter(|(_, fty)| self.ty_has_invariant(*fty))
                            .collect();
                        let mut stmts = Vec::new();
                        // Validate child fields bottom-up before checking this
                        // struct's own invariant, so any verified helper called
                        // by the parent invariant sees valid child structs.
                        for (fid, fty) in checked_fields {
                            let guard_fn = self.invariant_guard_fn(fty, span);
                            let proj = typed::Expr::new(
                                ExprKind::Field {
                                    base: Box::new(typed::Expr::new(
                                        ExprKind::Local(param),
                                        ty,
                                        span,
                                    )),
                                    index: fid,
                                },
                                fty,
                                span,
                            );
                            stmts.push(typed::Stmt::Expr(typed::Expr::new(
                                ExprKind::CallFunc {
                                    func: guard_fn,
                                    args: vec![proj],
                                },
                                Ty::UNIT,
                                span,
                            )));
                        }
                        self.push_invariant_guards(con, param, &args, &mut stmts, true);
                        typed::Expr::new(
                            ExprKind::Block {
                                stmts,
                                tail: Some(Box::new(typed::Expr::new(
                                    ExprKind::Unit,
                                    Ty::UNIT,
                                    span,
                                ))),
                            },
                            Ty::UNIT,
                            span,
                        )
                    }
                    TyDef::Enum { variants } => {
                        let variant_fields: Vec<(VariantId, Vec<(FieldId, Ty)>)> = variants
                            .entries()
                            .map(|(vid, v)| {
                                let fs = v
                                    .fields
                                    .entries()
                                    .map(|(fid, f)| (fid, self.sub(&f.ty, &args)))
                                    .filter(|(_, fty)| self.ty_has_invariant(*fty))
                                    .collect();
                                (vid, fs)
                            })
                            .collect();
                        let mut arms = Vec::new();
                        for (vid, fs) in variant_fields {
                            if fs.is_empty() {
                                continue;
                            }
                            let mut field_pats = Vec::new();
                            let mut arm_stmts = Vec::new();
                            for (fid, fty) in fs {
                                let bound = self.locals.push(typed::Local {
                                    name: Name::new("$inv"),
                                    ty: fty,
                                    span,
                                });
                                field_pats.push(typed::FieldPat {
                                    index: fid,
                                    pattern: typed::Pattern {
                                        kind: PatKind::Bind {
                                            local: bound,
                                            sub: None,
                                        },
                                        ty: fty,
                                        span,
                                    },
                                });
                                let guard_fn = self.invariant_guard_fn(fty, span);
                                arm_stmts.push(typed::Stmt::Expr(typed::Expr::new(
                                    ExprKind::CallFunc {
                                        func: guard_fn,
                                        args: vec![typed::Expr::new(
                                            ExprKind::Local(bound),
                                            fty,
                                            span,
                                        )],
                                    },
                                    Ty::UNIT,
                                    span,
                                )));
                            }
                            arms.push(typed::Arm {
                                pattern: typed::Pattern {
                                    kind: PatKind::Variant {
                                        con,
                                        variant: vid,
                                        fields: field_pats,
                                    },
                                    ty,
                                    span,
                                },
                                guard: None,
                                body: typed::Expr::new(
                                    ExprKind::Block {
                                        stmts: arm_stmts,
                                        tail: Some(Box::new(typed::Expr::new(
                                            ExprKind::Unit,
                                            Ty::UNIT,
                                            span,
                                        ))),
                                    },
                                    Ty::UNIT,
                                    span,
                                ),
                                span,
                            });
                        }
                        arms.push(typed::Arm {
                            pattern: typed::Pattern {
                                kind: PatKind::Wild,
                                ty,
                                span,
                            },
                            guard: None,
                            body: typed::Expr::new(ExprKind::Unit, Ty::UNIT, span),
                            span,
                        });
                        typed::Expr::new(
                            ExprKind::Match {
                                scrutinee: Box::new(typed::Expr::new(
                                    ExprKind::Local(param),
                                    ty,
                                    span,
                                )),
                                arms,
                            },
                            Ty::UNIT,
                            span,
                        )
                    }
                    TyDef::Prim(_) => {
                        crate::diagnostics::ice("primitive types never carry invariants")
                    }
                }
            }
            _ => crate::diagnostics::ice("only containers and structs carry invariants"),
        };

        let locals = std::mem::replace(&mut self.locals, saved_locals);
        let f = self.funcs.get_mut(idx);
        f.params = vec![param];
        f.locals = locals;
        f.set_body(body);
        idx
    }

    /// Builds a tail-recursive helper `fn(xs: [Elem], i: Int): ()` that walks
    /// every element via `xs[i]` (`Option<Elem>`) and invokes `elem_guard`.
    fn array_invariant_loop_fn(
        &mut self,
        arr_ty: Ty,
        elem_ty: Ty,
        elem_guard: FuncIdx,
        span: Span,
    ) -> FuncIdx {
        let int_ty = self.tables().prim(Prim::I64);
        let option_con = self
            .checked
            .known_types
            .get("Option")
            .copied()
            .or_ice("Option is in the prelude");
        let some_vid = VariantId::FIRST;
        let opt_ty = Ty::con(option_con, [elem_ty]);

        let slot = self.funcs.len();
        let symbol = format!("buri$inv_guard_arr_{slot}");
        let loop_idx = self.funcs.push(Func {
            symbol: symbol.clone(),
            debug_name: symbol,
            params: Vec::new(),
            locals: typed::Locals::new(),
            kind: FuncKind::Body(typed::Expr::new(ExprKind::Unit, Ty::UNIT, span)),
            ret: Ty::UNIT,
            desc: None,
            env: false,
            span,
        });

        let mut locals = typed::Locals::new();
        let xs = locals.push(typed::Local {
            name: Name::new("$xs"),
            ty: arr_ty,
            span,
        });
        let i = locals.push(typed::Local {
            name: Name::new("$i"),
            ty: int_ty,
            span,
        });
        let elem = locals.push(typed::Local {
            name: Name::new("$elem"),
            ty: elem_ty,
            span,
        });

        let idx_expr = typed::Expr::new(
            ExprKind::Index {
                base: Box::new(typed::Expr::new(ExprKind::Local(xs), arr_ty, span)),
                index: Box::new(typed::Expr::new(ExprKind::Local(i), int_ty, span)),
                elem: elem_ty,
            },
            opt_ty,
            span,
        );
        let check_elem = typed::Expr::new(
            ExprKind::CallFunc {
                func: elem_guard,
                args: vec![typed::Expr::new(ExprKind::Local(elem), elem_ty, span)],
            },
            Ty::UNIT,
            span,
        );
        let next_i = typed::Expr::new(
            ExprKind::Prim {
                op: typed::PrimOp::Add,
                prim: Prim::I64,
                args: Box::new([
                    typed::Expr::new(ExprKind::Local(i), int_ty, span),
                    typed::Expr::new(ExprKind::Int(typed::Magnitude::new(1), false), int_ty, span),
                ]),
            },
            int_ty,
            span,
        );
        let recurse = typed::Expr::new(
            ExprKind::CallFunc {
                func: loop_idx,
                args: vec![typed::Expr::new(ExprKind::Local(xs), arr_ty, span), next_i],
            },
            Ty::UNIT,
            span,
        );
        let some_arm = typed::Arm {
            pattern: typed::Pattern {
                kind: PatKind::Variant {
                    con: option_con,
                    variant: some_vid,
                    fields: vec![typed::FieldPat {
                        index: FieldId::FIRST,
                        pattern: typed::Pattern {
                            kind: PatKind::Bind {
                                local: elem,
                                sub: None,
                            },
                            ty: elem_ty,
                            span,
                        },
                    }],
                },
                ty: opt_ty,
                span,
            },
            guard: None,
            body: typed::Expr::new(
                ExprKind::Block {
                    stmts: vec![typed::Stmt::Expr(check_elem)],
                    tail: Some(Box::new(recurse)),
                },
                Ty::UNIT,
                span,
            ),
            span,
        };
        let none_arm = typed::Arm {
            pattern: typed::Pattern {
                kind: PatKind::Wild,
                ty: opt_ty,
                span,
            },
            guard: None,
            body: typed::Expr::new(ExprKind::Unit, Ty::UNIT, span),
            span,
        };
        let body = typed::Expr::new(
            ExprKind::Match {
                scrutinee: Box::new(idx_expr),
                arms: vec![some_arm, none_arm],
            },
            Ty::UNIT,
            span,
        );

        let f = self.funcs.get_mut(loop_idx);
        f.params = vec![xs, i];
        f.locals = locals;
        f.set_body(body);
        loop_idx
    }

    /// Appends `contract.invariant` guard statements for `local` of struct `con`.
    /// When `is_external` is true, proof-only invariant clauses cannot be
    /// enforced at the untrusted boundary and are rejected.
    fn push_invariant_guards(
        &mut self,
        con: TyConId,
        local: LocalId,
        struct_targs: &[Ty],
        stmts: &mut Vec<typed::Stmt>,
        is_external: bool,
    ) {
        let Some(invs) = self.checked.struct_invariants.get(&con) else {
            return;
        };
        let mut base_map = HashMap::default();
        base_map.insert(invs.self_local, local);
        for clause in &invs.clauses {
            if expr_is_proof_only(&self.checked.tables, &clause.expr) {
                if is_external {
                    self.report_proof_only_boundary(clause.span, "invariant");
                }
                continue;
            }
            let cond =
                self.rewrite_contract_expr(&clause.expr, &invs.locals, &base_map, struct_targs);
            stmts.push(typed::Stmt::Expr(contract_guard_if(
                cond,
                "contract.invariant",
                clause.span,
            )));
        }
    }

    /// Wraps a constructed struct value in dev runtime invariant traps.
    fn wrap_invariant_guards(
        &mut self,
        con: TyConId,
        struct_ty: Ty,
        struct_targs: &[Ty],
        built: typed::Expr,
        span: Span,
    ) -> typed::Expr {
        if self.verified_active || self.in_contract_guard {
            return built;
        }
        let Some(invs) = self.checked.struct_invariants.get(&con) else {
            return built;
        };
        if !invs
            .clauses
            .iter()
            .any(|c| !expr_is_proof_only(&self.checked.tables, &c.expr))
        {
            return built;
        }
        let tmp = self.locals.push(typed::Local {
            name: Name::new("$inv"),
            ty: struct_ty,
            span,
        });
        let mut stmts = Vec::with_capacity(invs.clauses.len().saturating_add(1));
        stmts.push(typed::Stmt::Let {
            pattern: typed::Pattern {
                kind: PatKind::Bind {
                    local: tmp,
                    sub: None,
                },
                ty: struct_ty,
                span,
            },
            value: built,
            span,
        });
        self.push_invariant_guards(con, tmp, struct_targs, &mut stmts, false);
        typed::Expr {
            kind: ExprKind::Block {
                stmts,
                tail: Some(Box::new(typed::Expr {
                    kind: ExprKind::Local(tmp),
                    ty: struct_ty,
                    span,
                })),
            },
            ty: struct_ty,
            span,
        }
    }

    /// `body`'s expression at `targs`, with its locals retyped and left in
    /// `self.locals` for the caller to take.
    ///
    /// Parked there so that `rewrite` can retype the ones a corrected `Self`
    /// reaches — a lambda's parameter is a local of the function it is
    /// written in, and that is where the wrong layout was recorded.
    fn rewrite_body(&mut self, body: &typed::Body, targs: &[Ty]) -> typed::Expr {
        self.locals = (body.locals.iter())
            .map(|l| typed::Local {
                name: l.name,
                ty: self.sub(&l.ty, targs),
                span: l.span,
            })
            .collect();
        self.rewrite(&body.expr, targs)
    }

    /// Whether a JavaScript engine answers `id` itself ([`ENGINE_KEYS`]).
    /// Asked once per declaration rather than per instance, since spelling
    /// its runtime key is two allocations.
    fn engine_answers(&mut self, id: FnId) -> bool {
        if let Some(known) = self.engine_fns.get(&id) {
            return *known;
        }
        let key = self.runtime_key(self.checked.tables.fn_info(id));
        let answers = ENGINE_KEYS.contains(&key.as_str());
        self.engine_fns.insert(id, answers);
        answers
    }

    /// The name the backend looks up for an operation the runtime supplies.
    ///
    /// **The key does not carry `targs`, and that is deliberate**: one key
    /// names one runtime body, so every instantiation of a generic intrinsic
    /// shares a key and the type it was instantiated at does not survive the
    /// call. [`GENERIC_INTRINSICS`] is the rule for which keys that is allowed
    /// for, and this is where it is enforced.
    fn intrinsic_key(&self, info: &FnInfo, targs: &[Ty]) -> String {
        let key = self.runtime_key(info);
        // Only a bundled standard-library module can declare an operation the
        // runtime supplies — `resolve::record_intrinsic` guards on exactly this
        // — and a bodyless `fn` anywhere else is `missing-body`
        // from the parser. So this cannot be reached by any input, which is
        // what makes an `ice` the right shape for it rather than a diagnostic:
        // there is nothing the author of the *program* could do about it.
        let generic = !targs.is_empty() || !info.generics.is_empty();
        invariant_with(!generic | generic_intrinsic_allowed(&key), || {
            format!(
                "the intrinsic `{key}` is generic, and the key the runtime is reached by \
                 carries no type arguments — so nothing tells the runtime what it was \
                 instantiated at; if that is intended, add `{key}` to `GENERIC_INTRINSICS` \
                 in `middle/monomorphize.rs` alongside the stride, glue or descriptor \
                 that makes it sound"
            )
        });
        key
    }

    /// [`Monomorphizer::intrinsic_key`], unchecked.
    fn runtime_key(&self, info: &FnInfo) -> String {
        crate::profile::work(crate::profile::Work::RuntimeKeysSpelled, 1);
        let module = self
            .module_paths
            .get(info.module.index())
            .cloned()
            .unwrap_or_else(|| "core/number".into());
        // `core/str` is `str` and `ui/node` is `ui_node`, which is what
        // every backend's runtime table is written against. A standard library
        // module path is the module and nothing else — it never names a file
        // inside one, because there is nothing inside one to name — so there
        // is no surface name to take off here.
        let short = runtime_module_key(&module);
        match info.self_ty {
            // `core/str` exists for `Str`, so `str.Str.len` says it twice.
            // `core/number` is the defining module of a dozen types, so there the
            // type is what tells two conversions apart. A primitive's `impl`
            // could only be written in its own module, and none is.
            Some(con) if is_prim(self.tables(), con) && short != "number" => {
                format!("{short}.{}", info.name)
            }
            Some(con) => format!("{short}.{}.{}", self.tables().tycon(con).name, info.name),
            None => format!("{short}.{}", info.name),
        }
    }

    // -----------------------------------------------------------------------
    // Rewriting
    // -----------------------------------------------------------------------

    /// One substitution.
    ///
    /// Every type this pass writes goes through here. It used to apply a
    /// `Self` *correction* on the way out — see
    /// [`Monomorphizer::rewrite_call_args`] for what replaced it and why.
    ///
    /// The checker already gives contexts with the same settled bindings one
    /// type (`Tables::intern_ctx_type`). A context built in a generic body is
    /// settled only here, so [`Monomorphizer::canonical`] does the same for it.
    fn sub(&self, ty: &Ty, targs: &[Ty]) -> Ty {
        self.canonical(substitute(ty, targs, None))
    }

    /// `ty` with each context read at type arguments replaced by the one type
    /// for its bindings: the checker's, where it built a context binding the
    /// same, or else the first seen. Two such contexts with equal bindings
    /// have one layout and resolve every effect call alike, so they are one
    /// type, one instance and one symbol.
    ///
    /// Inline, because almost every type has no such context and leaves at
    /// the first test: a call per type substituted was most of the cost.
    #[inline]
    fn canonical(&self, ty: Ty) -> Ty {
        if !ty.has_ctx_args() {
            return ty;
        }
        self.canonical_held(ty)
    }

    /// [`Monomorphizer::canonical`] of a type that holds a context read at
    /// type arguments.
    fn canonical_held(&self, ty: Ty) -> Ty {
        match ty.kind() {
            TyKind::Ctx(id, _) => {
                let tables = self.tables();
                let bindings: Vec<(TraitId, Ty)> = tables
                    .ctx_type(*id)
                    .bindings
                    .iter()
                    .zip(field_types(tables, &ty))
                    .map(|((t, _), b)| (*t, self.canonical(b)))
                    .collect();
                if let Some(found) = self.ctx_canon.borrow().get(&bindings) {
                    return *found;
                }
                let closed = tables
                    .ctx_types
                    .entries()
                    .find(|(_, c)| c.bindings.iter().eq(bindings.iter()))
                    .map_or(ty, |(at, _)| Ty::ctx(at));
                self.ctx_canon.borrow_mut().insert(bindings, closed);
                closed
            }
            TyKind::Con(id, xs) => Ty::con(*id, xs.iter().map(|x| self.canonical(*x))),
            TyKind::Array(e) => Ty::array(self.canonical(*e)),
            TyKind::Tuple(es) => Ty::tuple(es.iter().map(|e| self.canonical(*e))),
            TyKind::Fn(ps, r) => {
                Ty::func(ps.iter().map(|p| self.canonical(*p)), self.canonical(*r))
            }
            _ => ty,
        }
    }

    /// Appends a local to the table of the body being rewritten and answers
    /// its id.
    ///
    /// Only [`Monomorphizer::rewrite_call_args`] uses this, for the receiver
    /// it binds and the parameters of the adapter it builds. A body is walked
    /// with its table parked on `self.locals` and the table is put back
    /// afterwards, so an entry added here reaches the emitted function.
    fn new_local(&mut self, name: &str, ty: Ty, span: Span) -> LocalId {
        self.locals.push(typed::Local {
            name: Name::new(name),
            ty,
            span,
        })
    }

    /// The arguments of a trait or effect call, with a `Self`-spelled callback
    /// **adapted** where *this instantiation* is what moved `Self`.
    ///
    /// `Self` is the implementing type, and `semantics/expressions.rs`'s
    /// `implementing_ty` reads it off the context's bindings wherever the
    /// front end can see a context. It cannot see one through a bounded type
    /// parameter: `fn serveOnce<C: Listen + ...>(ctx: C, ...)` is checked once
    /// for every instantiation at once (guides/compile-speed.md), so `Self`
    /// there is `C` — right when `C` is the implementation, and wrong when `C`
    /// turns out to be a context, which satisfies an effect by *naming* an
    /// implementation rather than by being one. Here `C` is known, so here is
    /// where that is put right.
    ///
    /// # Why the callback is adapted rather than retyped
    ///
    /// This used to *retype* the argument: `Self` was rewritten from the
    /// context down to the implementation through the whole argument subtree,
    /// so a handler's parameter got the layout the acceptor was going to hand
    /// it. That is right for a handler that ignores what it is handed, and it
    /// is a miscompile for one that does anything with it — because the rest of
    /// the subtree was rewritten too. An effect wrapper is the shape where that
    /// shows:
    ///
    /// ```text
    /// impl<C: Listen> Listen for Scoped<C> {
    ///   fn listen(self, .., onRequest: fn(Scoped<C>, Request) => Response) .. {
    ///     let arena = self.1;
    ///     self.0.listen(.., fn(c, request) => onRequest(Scoped(c, arena), request))
    ///   }
    /// }
    /// ```
    ///
    /// `onRequest` was built by the caller at `Scoped<C>` and `Scoped(c, arena)`
    /// is a `Scoped<C>` — but rewriting `C` to the implementation inside the
    /// lambda turned it into a `Scoped<`*acceptor*`>`, a struct of a different
    /// width, passed to a closure expecting the other one. Both native backends
    /// then read past the value; JavaScript lays nothing out and did not
    /// notice. Nothing scoped the rewrite to the positions the declaration
    /// actually spells `Self`, and nothing could have: the value that reaches
    /// the handler at run time is the acceptor, and no rewriting of types makes
    /// a `Scoped<C>` out of one.
    ///
    /// **So the value is corrected instead of the type.** The callback keeps
    /// the type the front end gave it — `fn(C, ...)`, at the receiver — and
    /// what is passed down is an adapter that drops the acceptor and hands the
    /// callback the receiver:
    ///
    /// ```text
    /// { let __recv = <receiver>;
    ///   __recv.listen(.., { let __handler = <callback>;
    ///                       fn(__a0, request) => __handler(__recv, request) }) }
    /// ```
    ///
    /// `__a0` carries the implementation's type, so the acceptor's own call is
    /// laid out the way its `impl` body wrote it, and the callback is entered
    /// at exactly the type the caller built it at. In the wrapper above `c` is
    /// then the context `self.0` — which is what `Scoped(c, arena)` always
    /// meant, and is `self` rebuilt.
    ///
    /// # The rule this settles
    ///
    /// **Inside a generic body, a `Self`-spelled callback is handed the
    /// receiver.** That is what the front end already types it as, and it is
    /// the only value the body can use: nothing in `C: Listen` names what
    /// implements `Listen` for `C`, so a handler written there can neither read
    /// the acceptor's fields nor call `C`'s other bounds on it. The receiver
    /// satisfies every bound `C` declares, which the acceptor need not — the
    /// gap recorded as "unsound-in-waiting" when `implementing_ty` landed is
    /// closed by this, not merely stopped from crashing.
    ///
    /// **Where the caller can see the context, `Self` is still the
    /// implementation.** `ctx.listen(.., fn(server, ..) => server.bindsTo)` on
    /// a `context` value is checked with `implementing_ty` and never reaches
    /// here, so a handler may still read a field of the acceptor exactly where
    /// the acceptor's type is in view. That is now the standard library's and
    /// an effect `impl`'s spelling only — everywhere else an effect is reached
    /// by handing the context to a function (SPEC 10.2), so `core/net/server`'s
    /// generic body is what every program's `listen` goes through and this
    /// adaptation is what every program's handler depends on.
    ///
    /// **A callback meant to receive the caller's context is not spelled
    /// `Self` and never reaches this.** `Tasks.parallel` takes `ctx: C` beside
    /// `self` and its step is `fn(C, Int, A) => B`, so `C` is an ordinary type
    /// argument, already the caller's context at every instantiation, with
    /// nothing here to do. Only `Self` is adapted, because only `Self` means
    /// the implementation (SPEC 10.6).
    ///
    /// **Only the arguments the declaration spells with `Self`, and only at the
    /// parameter positions it spells it in.** A trait method's other parameters
    /// cannot be a context — an effect-carrying parameter must be named `ctx`
    /// (SPEC 10.6, `effect-parameter-not-ctx`) — but a *method-generic* one
    /// instantiated at this same context would be an ordinary use of that type
    /// and not a `Self` at all, so the declaration says what is in scope rather
    /// than the shape of a type.
    ///
    /// The receiver is left alone past being bound to a local:
    /// [`Monomorphizer::resolve_trait_call`] reads the implementation out of it
    /// with a `CtxGet`, which is what makes the context the right type there.
    ///
    /// A `Self` **result**, and a `Self` that is not a callback parameter, are
    /// left alone: no effect declares either — only an effect can be a context
    /// binding (`context-binding-not-effect`), only a platform module or an effect package can
    /// declare an effect (`effect-outside-effect-directory`), and `Listen.listen` is
    /// the standard library's only `Self`-spelled parameter. A value at the
    /// context's type reaching a parameter at the implementation's is a type
    /// error the native IR verifier reports, which is the right failure for a
    /// shape nothing can write yet.
    fn rewrite_call_args(
        &mut self,
        trait_id: TraitId,
        method: MethodId,
        recv: &Ty,
        recv_at: &Ty,
        args: &[typed::Expr],
        targs: &[Ty],
    ) -> (Vec<typed::Expr>, Option<typed::Stmt>) {
        let implementation = match (recv.kind(), recv_at.kind()) {
            // The front end had the row in hand and used it.
            (TyKind::Ctx(..), _) => None,
            (_, TyKind::Ctx(id, ctx_args)) => self
                .tables()
                .ctx_type(*id)
                .get(trait_id)
                .map(|imp| self.sub(imp, ctx_args))
                .filter(|imp| imp != recv_at),
            _ => None,
        };
        let mut out = self.rewrite_all(args, targs);
        let Some(implementation) = implementation else {
            return (out, None);
        };

        // Which parameter of which argument the *declaration* spells `Self`.
        // Argument 0 is the receiver and is never one of these.
        let spelled: Vec<Vec<usize>> = self
            .tables()
            .trait_(trait_id)
            .methods
            .get(method)
            .params
            .iter()
            .map(|p| self_positions(&p.ty))
            .collect();
        let adapted = |rest: &[typed::Expr]| {
            rest.iter()
                .zip(spelled.iter().skip(1))
                .any(|(_, at)| !at.is_empty())
        };
        let Some((slot, rest)) = out.split_first_mut().filter(|(_, rest)| adapted(rest)) else {
            return (out, None);
        };

        // The receiver is bound once: the call reads it, and so does every
        // adapter, and a lambda captures locals rather than expressions.
        let recv_ty = slot.ty;
        let span = slot.span;
        let bound = self.new_local("__recv", recv_ty, span);
        let stands_for = typed::Expr::new(ExprKind::Local(bound), recv_ty, span);
        let receiver = std::mem::replace(slot, stands_for);
        let prelude = typed::Stmt::Let {
            pattern: typed::Pattern {
                kind: PatKind::Bind {
                    local: bound,
                    sub: None,
                },
                ty: recv_ty,
                span,
            },
            value: receiver,
            span,
        };

        // Only a function's parameters can be spelled `Self` inside it.
        let adapt = rest
            .iter_mut()
            .zip(spelled.iter().skip(1))
            .filter(|(_, at)| !at.is_empty())
            .filter_map(|(argument, at)| match argument.ty.kind() {
                TyKind::Fn(params, ret) => Some((argument, at, params, ret)),
                _ => None,
            });
        for (argument, at, params, ret) in adapt {
            let callback_ty = argument.ty;
            let span = argument.span;
            let held = self.new_local("__handler", callback_ty, span);
            // The adapter's own parameters: the implementation's type where the
            // declaration spelled `Self`, the declared type everywhere else.
            let mut binders = Vec::with_capacity(params.len());
            let mut forwarded = Vec::with_capacity(params.len());
            for (k, p) in params.iter().enumerate() {
                let is_self = at.contains(&k);
                let ty = if is_self { implementation } else { *p };
                let id = self.new_local(&format!("__a{k}"), ty, span);
                binders.push(id);
                forwarded.push(if is_self {
                    typed::Expr::new(ExprKind::Local(bound), recv_ty, span)
                } else {
                    typed::Expr::new(ExprKind::Local(id), ty, span)
                });
            }
            let adapter_ty =
                Ty::func(
                    params.iter().enumerate().map(|(k, p)| {
                        if at.contains(&k) {
                            implementation
                        } else {
                            *p
                        }
                    }),
                    *ret,
                );
            let body = typed::Expr::new(
                ExprKind::CallValue {
                    callee: Box::new(typed::Expr::new(ExprKind::Local(held), callback_ty, span)),
                    args: forwarded,
                },
                *ret,
                span,
            );
            let adapter = typed::Expr::new(
                ExprKind::Lambda {
                    params: binders,
                    body: Box::new(body),
                    captures: vec![bound, held],
                },
                adapter_ty,
                span,
            );
            let callback =
                std::mem::replace(argument, typed::Expr::new(ExprKind::Error, Ty::ERROR, span));
            *argument = typed::Expr::new(
                ExprKind::Block {
                    stmts: vec![typed::Stmt::Let {
                        pattern: typed::Pattern {
                            kind: PatKind::Bind {
                                local: held,
                                sub: None,
                            },
                            ty: callback_ty,
                            span,
                        },
                        value: callback,
                        span,
                    }],
                    tail: Some(Box::new(adapter)),
                },
                adapter_ty,
                span,
            );
        }
        (out, Some(prelude))
    }

    /// `a < b` behind an `Ordered` bound, at a `T` that turned out to be a float.
    ///
    /// The operator is IEEE's at a float wherever it is written (SPEC 6.2), and
    /// `compare` is not: it orders NaN last. So the test
    /// on the `Order` that `semantics`'s `order_test` built becomes the
    /// primitive operator it stands for. Its match, its arms and its call all
    /// carry the operator's span, which a `match` someone wrote cannot.
    ///
    /// Answers the operator and the call's operands.
    fn float_operator<'e>(
        &self,
        e: &'e typed::Expr,
        targs: &[Ty],
    ) -> Option<(typed::PrimOp, Prim, [&'e typed::Expr; 2])> {
        let ExprKind::Match { scrutinee, arms } = &e.kind else {
            return None;
        };
        let ExprKind::CallTrait { recv, args, .. } = &scrutinee.kind else {
            return None;
        };
        let [tested, rest] = arms.as_slice() else {
            return None;
        };
        let [lhs, rhs] = args.as_slice() else {
            return None;
        };
        let spans = [scrutinee.span, tested.span, rest.span];
        if spans.iter().any(|s| *s != e.span) {
            return None;
        }
        // Only `order_test` builds a match whose arms all carry its own span:
        // `Ordered.compare` tested for one variant of `Order`, that arm
        // answering a `Bool` and `_` answering the other.
        let prim = self
            .tables()
            .as_prim(&self.sub(recv, targs))
            .filter(|p| p.is_float())?;
        // `Order`'s variants in declaration order: `Less`, `Equal`, `Greater`.
        let op = match (&tested.pattern.kind, &tested.body.kind) {
            (
                PatKind::Variant {
                    variant: VariantId::LESS,
                    ..
                },
                ExprKind::Bool(true),
            ) => typed::PrimOp::Lt,
            (
                PatKind::Variant {
                    variant: VariantId::LESS,
                    ..
                },
                ExprKind::Bool(false),
            ) => typed::PrimOp::Ge,
            (
                PatKind::Variant {
                    variant: VariantId::GREATER,
                    ..
                },
                ExprKind::Bool(true),
            ) => typed::PrimOp::Gt,
            (
                PatKind::Variant {
                    variant: VariantId::GREATER,
                    ..
                },
                ExprKind::Bool(false),
            ) => typed::PrimOp::Le,
            _ => return None,
        };
        Some((op, prim, [lhs, rhs]))
    }

    /// The instantiation of `e` at `targs`, built from the checked tree in
    /// one walk.
    ///
    /// By reference, because the checked bodies are shared by every program
    /// a compilation builds: rewriting a copy cost a walk of the whole tree
    /// to copy it before the walk that rewrote it.
    fn rewrite(&mut self, e: &typed::Expr, targs: &[Ty]) -> typed::Expr {
        let ty = self.sub(&e.ty, targs);
        let span = e.span;
        if let Some((op, prim, [lhs, rhs])) = self.float_operator(e, targs) {
            let args = Box::new([self.rewrite(lhs, targs), self.rewrite(rhs, targs)]);
            return typed::Expr::new(ExprKind::Prim { op, prim, args }, ty, span);
        }
        let kind = match &e.kind {
            ExprKind::CallFn { func, args } => {
                if self.checked.tables.fn_info(func.id).is_lemma {
                    return typed::Expr::new(ExprKind::Unit, Ty::UNIT, span);
                }
                if let Some(call) = self.upsert_inline(func, args, span, targs) {
                    return self.rewrite(&typed::Expr::new(call, ty, span), targs);
                }
                let id = func.id;
                // The one place the two index spaces meet: a declaration and
                // its type arguments in, one concrete function out.
                let resolved: Vec<Ty> = func.targs.iter().map(|t| self.sub(t, targs)).collect();
                if let Some(word) = self.flags_constant(id, &ty, span) {
                    return word;
                }
                if let Some(converted) = self.index_conversion(id, &resolved, args, span) {
                    return self.rewrite(&converted, targs);
                }
                let mut args = self.rewrite_all(args, targs);
                let mut resolved = resolved;
                if let Some(erased) = self.erased(id, &resolved) {
                    args = self.erased_args(id, &erased, args);
                    resolved = erased;
                }
                // Tested here, as a build that doesn't narrow passes every call.
                if self.narrow {
                    if let Some((narrowed, changes)) = self.narrowed(id, &resolved) {
                        args = self.narrowed_args(id, &changes, args);
                        resolved = narrowed;
                    }
                }
                let key = match self.site_of(id, span) {
                    Some(site) => {
                        args.push(self.site_arg(site, span));
                        Key::Sited(id, resolved)
                    }
                    None => Key::Fn(id, resolved),
                };
                let slot = self.request(key);
                ExprKind::CallFunc { func: slot, args }
            }
            ExprKind::CallTrait {
                trait_id,
                method,
                recv,
                targs: mt,
                args,
            } => {
                let recv_at = self.sub(recv, targs);
                let mt: Vec<Ty> = mt.iter().map(|t| self.sub(t, targs)).collect();
                let (args, prelude) =
                    self.rewrite_call_args(*trait_id, *method, recv, &recv_at, args, targs);
                let call = self.resolve_trait_call(*trait_id, *method, recv_at, mt, args, span);
                // The receiver's binding scopes over the call *and* over the
                // adapters in its arguments, so it is a statement in front of
                // the whole call rather than part of one argument.
                match prelude {
                    None => call,
                    Some(stmt) => ExprKind::Block {
                        stmts: vec![stmt],
                        tail: Some(Box::new(typed::Expr::new(call, ty, span))),
                    },
                }
            }
            ExprKind::FnRef(typed::Callee { id, targs: ft }) => {
                let resolved: Vec<Ty> = ft.iter().map(|t| self.sub(t, targs)).collect();
                let slot = self.request(Key::Fn(*id, resolved));
                ExprKind::FuncRef(slot)
            }
            ExprKind::CtxCall { decl, ctor } => {
                let slot = self.request(Key::CtxCtor(*decl, *ctor));
                ExprKind::CallFunc {
                    func: slot,
                    args: Vec::new(),
                }
            }
            ExprKind::Const(cid) => {
                // A constant is inlined: it has no address and nothing can
                // observe whether it was shared.
                let extracted = self.extracted;
                match extracted.consts.get(cid) {
                    Some(v) => return self.rewrite(v, &[]),
                    None => ExprKind::Error,
                }
            }
            ExprKind::CtxLit { bindings, ctx } => ExprKind::CtxLit {
                bindings: bindings
                    .iter()
                    .map(|(t, v)| (*t, self.rewrite(v, targs)))
                    .collect(),
                ctx: *ctx,
            },
            ExprKind::CtxGet {
                base,
                trait_id,
                field,
            } => ExprKind::CtxGet {
                base: self.rewrite_boxed(base, targs),
                trait_id: *trait_id,
                field: *field,
            },
            ExprKind::CallValue { callee, args } => ExprKind::CallValue {
                callee: self.rewrite_boxed(callee, targs),
                args: self.rewrite_all(args, targs),
            },
            ExprKind::StructLit {
                con,
                targs: st,
                fields,
            } => {
                let decl_fields = self.checked.tables.tycon(*con).fields();
                let fields: Vec<typed::Expr> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f_expr)| {
                        if decl_fields.get(FieldId::declared(i)).ghost {
                            typed::Expr {
                                kind: ExprKind::Unit,
                                ty: Ty::UNIT,
                                span: f_expr.span,
                            }
                        } else {
                            self.rewrite(f_expr, targs)
                        }
                    })
                    .collect();
                if let Some(word) = self.flags_word(&ty, span) {
                    return word.pack(fields);
                }
                let st_sub: Vec<Ty> = st.iter().map(|t| self.sub(t, targs)).collect();
                let lit = typed::Expr {
                    kind: ExprKind::StructLit {
                        con: *con,
                        targs: st_sub.clone(),
                        fields,
                    },
                    ty,
                    span,
                };
                return self.wrap_invariant_guards(*con, ty, &st_sub, lit, span);
            }
            ExprKind::StructUpdate { con, base, updates } => {
                let base = self.rewrite_boxed(base, targs);
                let decl_fields = self.checked.tables.tycon(*con).fields();
                let updates: Vec<(FieldId, typed::Expr)> = updates
                    .iter()
                    .filter(|(i, _)| !decl_fields.get(*i).ghost)
                    .map(|(i, v)| (*i, self.rewrite(v, targs)))
                    .collect();
                if let Some(word) = self.flags_word(&ty, span) {
                    let bits = updates.into_iter().map(|(i, v)| (i.index(), v));
                    return word.update(*base, bits.collect());
                }
                let st_sub: Vec<Ty> = match ty.kind() {
                    TyKind::Con(_, args) => args.to_vec(),
                    _ => Vec::new(),
                };
                if updates.is_empty() {
                    return self.wrap_invariant_guards(*con, ty, &st_sub, *base, span);
                }
                let upd = typed::Expr {
                    kind: ExprKind::StructUpdate {
                        con: *con,
                        base,
                        updates,
                    },
                    ty,
                    span,
                };
                return self.wrap_invariant_guards(*con, ty, &st_sub, upd, span);
            }
            ExprKind::EnumLit {
                con,
                targs: et,
                variant,
                args,
            } => ExprKind::EnumLit {
                con: *con,
                targs: et.iter().map(|t| self.sub(t, targs)).collect(),
                variant: *variant,
                args: self.rewrite_all(args, targs),
            },
            ExprKind::Tuple(xs) => ExprKind::Tuple(self.rewrite_all(xs, targs)),
            ExprKind::Array { elem, elems } => ExprKind::Array {
                elem: self.sub(elem, targs),
                elems: self.rewrite_all(elems, targs),
            },
            ExprKind::Field { base, index } => {
                let base = self.rewrite_boxed(base, targs);
                if let Some(word) = self.flags_word(&base.ty, span) {
                    return word.bit(*base, index.index());
                }
                ExprKind::Field {
                    base,
                    index: *index,
                }
            }
            ExprKind::TupleIndex { base, index } => ExprKind::TupleIndex {
                base: self.rewrite_boxed(base, targs),
                index: *index,
            },
            ExprKind::Index { base, index, elem } => ExprKind::Index {
                base: self.rewrite_boxed(base, targs),
                index: self.rewrite_boxed(index, targs),
                elem: self.sub(elem, targs),
            },
            ExprKind::Block { stmts, tail } => {
                let upsert = self.may_upsert(stmts, tail.as_deref());
                if upsert || self.may_read_early(stmts, tail.as_deref()) {
                    // Rewriting the reads takes the block apart, so it works
                    // on a copy of this block alone.
                    let (mut stmts, mut tail) = (stmts.clone(), tail.clone());
                    if upsert {
                        self.upsert_block(&mut stmts, &mut tail, targs);
                    }
                    self.early_reads(&mut stmts, &mut tail, targs);
                    self.block(&stmts, tail.as_deref(), targs)
                } else {
                    self.block(stmts, tail.as_deref(), targs)
                }
            }
            ExprKind::If { cond, then, else_ } => ExprKind::If {
                cond: self.rewrite_boxed(cond, targs),
                then: self.rewrite_boxed(then, targs),
                else_: self.rewrite_boxed(else_, targs),
            },
            ExprKind::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: self.rewrite_boxed(scrutinee, targs),
                arms: arms
                    .iter()
                    .map(|a| typed::Arm {
                        pattern: self.rewrite_pattern(&a.pattern, targs),
                        guard: a.guard.as_ref().map(|g| self.rewrite(g, targs)),
                        body: self.rewrite(&a.body, targs),
                        span: a.span,
                    })
                    .collect(),
            },
            ExprKind::Lambda {
                params,
                body,
                captures,
            } => ExprKind::Lambda {
                params: params.clone(),
                body: self.rewrite_boxed(body, targs),
                captures: captures.clone(),
            },
            ExprKind::And { lhs, rhs } => ExprKind::And {
                lhs: self.rewrite_boxed(lhs, targs),
                rhs: self.rewrite_boxed(rhs, targs),
            },
            ExprKind::Or { lhs, rhs } => ExprKind::Or {
                lhs: self.rewrite_boxed(lhs, targs),
                rhs: self.rewrite_boxed(rhs, targs),
            },
            ExprKind::Try { base, kind } => ExprKind::Try {
                base: self.rewrite_boxed(base, targs),
                kind: *kind,
            },
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                ExprKind::Prim {
                    op: *op,
                    prim: *prim,
                    args: Box::new([self.rewrite(lhs, targs), self.rewrite(rhs, targs)]),
                }
            }
            ExprKind::Unary { op, prim, arg } => ExprKind::Unary {
                op: *op,
                prim: *prim,
                arg: self.rewrite_boxed(arg, targs),
            },
            ExprKind::Template { parts } => ExprKind::Template {
                parts: parts
                    .iter()
                    .map(|p| match p {
                        typed::TemplatePart::Text(t) => typed::TemplatePart::Text(*t),
                        typed::TemplatePart::Hole(h)
                        | typed::TemplatePart::Shown { value: h, .. } => {
                            let h = self.rewrite(h, targs);
                            self.render_hole(h)
                        }
                    })
                    .collect(),
            },
            ExprKind::Intrinsic {
                name,
                targs: it,
                args,
            } => ExprKind::Intrinsic {
                name: *name,
                targs: it.iter().map(|t| self.sub(t, targs)).collect(),
                args: self.rewrite_all(args, targs),
            },
            other => other.clone(),
        };
        typed::Expr::new(kind, ty, span)
    }

    /// A block's statements and tail, rewritten.
    fn block(
        &mut self,
        stmts: &[typed::Stmt],
        tail: Option<&typed::Expr>,
        targs: &[Ty],
    ) -> ExprKind {
        ExprKind::Block {
            stmts: stmts
                .iter()
                .map(|s| match s {
                    typed::Stmt::Let {
                        pattern,
                        value,
                        span,
                    } => typed::Stmt::Let {
                        pattern: self.rewrite_pattern(pattern, targs),
                        value: self.rewrite(value, targs),
                        span: *span,
                    },
                    typed::Stmt::Expr(x) => typed::Stmt::Expr(self.rewrite(x, targs)),
                })
                .collect(),
            tail: tail.map(|t| self.rewrite_boxed(t, targs)),
        }
    }

    /// [`Monomorphizer::rewrite`], into a box.
    fn rewrite_boxed(&mut self, e: &typed::Expr, targs: &[Ty]) -> Box<typed::Expr> {
        Box::new(self.rewrite(e, targs))
    }

    fn rewrite_all(&mut self, xs: &[typed::Expr], targs: &[Ty]) -> Vec<typed::Expr> {
        xs.iter().map(|x| self.rewrite(x, targs)).collect()
    }

    fn rewrite_fields(&mut self, fields: &[typed::FieldPat], targs: &[Ty]) -> Vec<typed::FieldPat> {
        fields
            .iter()
            .map(|f| typed::FieldPat {
                index: f.index,
                pattern: self.rewrite_pattern(&f.pattern, targs),
            })
            .collect()
    }

    fn rewrite_patterns(&mut self, ps: &[typed::Pattern], targs: &[Ty]) -> Vec<typed::Pattern> {
        ps.iter().map(|x| self.rewrite_pattern(x, targs)).collect()
    }

    fn rewrite_pattern(&mut self, p: &typed::Pattern, targs: &[Ty]) -> typed::Pattern {
        let ty = self.sub(&p.ty, targs);
        let kind = match &p.kind {
            PatKind::Bind { local, sub } => PatKind::Bind {
                local: *local,
                sub: sub
                    .as_ref()
                    .map(|s| Box::new(self.rewrite_pattern(s, targs))),
            },
            PatKind::Tuple(ps) => PatKind::Tuple(self.rewrite_patterns(ps, targs)),
            PatKind::Struct { con, fields } => {
                let decl_fields = self.checked.tables.tycon(*con).fields();
                let fields = fields
                    .iter()
                    .filter(|f| !decl_fields.get(f.index).ghost)
                    .map(|f| typed::FieldPat {
                        index: f.index,
                        pattern: self.rewrite_pattern(&f.pattern, targs),
                    })
                    .collect();
                PatKind::Struct { con: *con, fields }
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => PatKind::Variant {
                con: *con,
                variant: *variant,
                fields: self.rewrite_fields(fields, targs),
            },
            PatKind::Array { elem, elems, rest } => PatKind::Array {
                elem: self.sub(elem, targs),
                elems: self.rewrite_patterns(elems, targs),
                rest: *rest,
            },
            PatKind::Or(ps) => PatKind::Or(self.rewrite_patterns(ps, targs)),
            PatKind::Int(v, negative) => self.number(&ty, typed::NumberLit::Int(*v, *negative)),
            PatKind::Float(v) => self.number(&ty, typed::NumberLit::Float(*v)),
            other => other.clone(),
        };
        typed::Pattern {
            kind,
            ty,
            span: p.span,
        }
    }

    /// A number literal pattern at `ty`, with the primitive it compares at.
    ///
    /// A literal pattern unifies with a numeric primitive or with a type
    /// parameter that `targs` has just made one, so a `ty` that is neither is
    /// an error type, whose diagnostic was already reported: poison.
    fn number(&self, ty: &Ty, value: typed::NumberLit) -> PatKind {
        match self.tables().as_prim(ty) {
            Some(prim) => PatKind::Number { prim, value },
            None => PatKind::Error,
        }
    }

    /// Turns a trait or effect call into a direct one. This is where the
    /// effect system stops costing anything: a context is a record of
    /// implementations, and by here the record's shape is known.
    fn resolve_trait_call(
        &mut self,
        trait_id: TraitId,
        method: MethodId,
        recv: Ty,
        method_targs: Vec<Ty>,
        mut args: Vec<typed::Expr>,
        span: Span,
    ) -> ExprKind {
        // A context value: read the implementation out of it, then dispatch on
        // that implementation's own type.
        if let TyKind::Ctx(id, ctx_args) = recv.kind() {
            // Checking already refused every call that could reach a context
            // without the effect: directly, through a bounded parameter, and
            // through a conditional `impl` such as `impl<C: Stdout> Stdout
            // for Scoped<C>`, whose bound `Infer::satisfies` checks too.
            let (field, impl_ty) =
                self.tables().ctx_type(*id).binding(trait_id).or_ice(
                    "checking proved every effect call's context binds the effect it calls",
                );
            let impl_ty = self.sub(&impl_ty, ctx_args);
            let first = args
                .first_mut()
                .or_ice("an effect call's first argument is its context");
            let base = std::mem::replace(first, typed::Expr::new(ExprKind::Error, Ty::ERROR, span));
            *first = typed::Expr::new(
                ExprKind::CtxGet {
                    base: Box::new(base),
                    trait_id,
                    field,
                },
                impl_ty,
                span,
            );
            return self.resolve_trait_call(trait_id, method, impl_ty, method_targs, args, span);
        }

        // The structural traits are defined on `[T]`, tuples and unit by
        // their components (SPEC 5.11), with no `impl` to find.
        if matches!(
            recv.kind(),
            TyKind::Array(_) | TyKind::Tuple(_) | TyKind::Unit
        ) {
            return self.structural_call(trait_id, method, &recv, args, span);
        }

        // A type with no `Show`, reached from a hand-written one whose `Show`
        // bound a report waived, is walked by its shape.
        let unshowable = match recv.kind() {
            TyKind::Fn(..) => true,
            TyKind::Con(con, _) => !self.tables().impls.contains_key(&(trait_id, *con)),
            _ => false,
        };
        if trait_id == TraitId::SHOW && unshowable {
            return self.structural_call(trait_id, method, &recv, args, span);
        }

        // Checking proved the receiver satisfies the trait: a type nothing
        // determined is `()`, and a function satisfies only `Show`, both
        // handled above.
        let con = recv
            .head()
            .or_ice("checking proved a trait call's receiver is a named type here");
        let imp = self
            .tables()
            .impls
            .get(&(trait_id, con))
            .cloned()
            .or_ice("checking proved a trait call's receiver implements the trait");

        // `derive` generates the trait's methods structurally: struct fields
        // in declaration order, enum variants in declaration order, recursing
        // into field types. It is a fold over one type definition.
        if imp.is_derived() {
            return self.structural_call(trait_id, method, &recv, args, span);
        }

        // An `impl` that leaves a method out is refused by checking.
        let fid = imp
            .method(method)
            .or_ice("checking proved an `impl` supplies every method of its trait");
        let instance_targs =
            match instance_targs(&imp.head, &recv, imp.generics.len(), &method_targs) {
                Ok(targs) => targs,
                Err(err) => {
                    let name = self.tables().trait_(trait_id).name.clone();
                    self.diags.push(
                        Diagnostic::templated("undetermined-type", span)
                            .with_bind("function", format!("a `{name}` method"))
                            .with_note(err.note())
                            .with_fix(err.fix()),
                    );
                    return ExprKind::Error;
                }
            };

        let mut instance_targs = instance_targs;
        if let Some(erased) = self.erased(fid, &instance_targs) {
            args = self.erased_args(fid, &erased, args);
            instance_targs = erased;
        }
        // Tested here, as a build that doesn't narrow passes every call.
        if self.narrow {
            if let Some((narrowed, changes)) = self.narrowed(fid, &instance_targs) {
                args = self.narrowed_args(fid, &changes, args);
                instance_targs = narrowed;
            }
        }
        let slot = self.request(Key::Fn(fid, instance_targs));
        ExprKind::CallFunc { func: slot, args }
    }

    /// One template hole, rendered where the type is not one a backend renders
    /// from its static type on its own.
    ///
    /// SPEC 3.6 admits a hole whose type's `Show` is derived, and a derived
    /// `Show` *is* `structuralShow` — the same rewrite `structural_call` makes
    /// of `x.show(ctx)` at a derived impl, context dropped and descriptor
    /// appended. Making the hole that call here rather than in each backend is
    /// what keeps all three agreeing: the JavaScript generator already
    /// compiles `structuralShow` to `$show(v, d)`, and `middle::derives`
    /// replaces it with a call to the function it generated for the type. A
    /// primitive is left alone, because both ends render one from its static
    /// type with no descriptor and no call at all.
    fn render_hole(&mut self, h: typed::Expr) -> typed::TemplatePart {
        if let Some(prim) = self.tables().as_prim(&h.ty) {
            return match prim {
                Prim::Str | Prim::Template => typed::TemplatePart::Hole(h),
                prim => typed::TemplatePart::Shown { prim, value: h },
            };
        }
        let span = h.span;
        let desc = self.descriptor(&h.ty);
        let str_ty = self.tables().prim(Prim::Str);
        let desc_ty = self.tables().prim(Prim::U32);
        let desc_arg = typed::Expr::new(
            ExprKind::Int(typed::Magnitude::new(desc as u128), false),
            desc_ty,
            span,
        );
        typed::TemplatePart::Hole(typed::Expr::new(
            ExprKind::Intrinsic {
                name: "structuralShow".into(),
                targs: Box::default(),
                args: vec![h, desc_arg],
            },
            str_ty,
            span,
        ))
    }

    /// The structural implementations `derive` stands for. They are emitted as
    /// runtime operations over a type descriptor rather than as generated
    /// source, which keeps the output small: one `$eq` in the runtime rather
    /// than one per type.
    fn structural_call(
        &mut self,
        trait_id: TraitId,
        method: MethodId,
        recv: &Ty,
        args: Vec<typed::Expr>,
        span: Span,
    ) -> ExprKind {
        // A descriptor knows shapes rather than `impl`s, so where the shape
        // reaches a hand-written one the derive is generated instead (#258).
        if let Some(call) = self.hand_written_derive(trait_id, recv, &args) {
            return call;
        }
        if trait_id == TraitId::SHOW {
            if let Some(call) = self.shown_by_shape(recv, &args) {
                return call;
            }
        }
        let name = self.tables().trait_(trait_id).name.clone();
        let desc = self.descriptor(recv);
        let desc_ty = self.tables().prim(Prim::U32);
        let desc_arg = typed::Expr::new(
            ExprKind::Int(typed::Magnitude::new(desc as u128), false),
            desc_ty,
            span,
        );
        let mut all = args;
        all.push(desc_arg);
        match (name.as_str(), method) {
            ("Equal", _) => ExprKind::Intrinsic {
                name: "structuralEq".into(),
                targs: Box::default(),
                args: all,
            },
            ("Ordered", _) => ExprKind::Intrinsic {
                name: "structuralCompare".into(),
                targs: Box::default(),
                args: all,
            },
            // `show` and `toJson` each take a context they do not use here:
            // rendering, and building the tree, are the runtime's. Drop it so
            // the intrinsic sees value and descriptor only.
            ("Show", _) => ExprKind::Intrinsic {
                name: "structuralShow".into(),
                targs: Box::default(),
                args: value_and_descriptor(&all),
            },
            ("ToJson", _) => ExprKind::Intrinsic {
                name: "structuralToJson".into(),
                targs: Box::default(),
                args: value_and_descriptor(&all),
            },
            ("Hash", _) => ExprKind::Intrinsic {
                name: "structuralHash".into(),
                targs: Box::default(),
                args: all,
            },
            // The operator traits derived on a newtype: apply the operation to
            // the wrapped value and rewrap.
            (op @ ("Add" | "Subtract" | "Multiply" | "Divide" | "Remainder" | "Negate"), _) => {
                self.derived_operator((trait_id, method, op), recv, all, span)
            }
            ("Flags", _) => {
                all.pop(); // the descriptor, which the word does not need
                let word = self
                    .flags_word(recv, span)
                    .or_ice("checking refused every `derive Flags` that is not a word");
                let method = self
                    .tables()
                    .trait_(trait_id)
                    .methods
                    .get(method)
                    .name
                    .clone();
                self.flags_method(word, &method, all)
            }
            _ => {
                self.diags.push(
                    Diagnostic::templated("trait-not-derivable", span)
                        .with_bind("trait", name.clone()),
                );
                ExprKind::Error
            }
        }
    }

    /// The word a `derive Flags` type is stored in, when `ty` is one.
    fn flags_word(&self, ty: &Ty, span: Span) -> Option<crate::compiler::middle::flags::Word> {
        let prim = self.tables().flags_word_of(ty)?;
        let fields = ty
            .head()
            .map_or(0, |con| self.tables().tycon(con).fields().len());
        let bool_ty = self.tables().prim(Prim::Bool);
        Some(crate::compiler::middle::flags::Word {
            prim,
            fields,
            ty: *ty,
            bool_ty,
            span,
        })
    }

    /// `flags.none<T>()` and `flags.all<T>()`, which are the word with no bit
    /// and with every bit set. `None` for any other call.
    fn flags_constant(&self, id: FnId, ty: &Ty, span: Span) -> Option<typed::Expr> {
        let info = self.tables().fn_info(id);
        if info.self_ty.is_some() || !info.intrinsic {
            return None;
        }
        let module = self.module_paths.get(info.module.index())?;
        if module != crate::compiler::semantics::resolve::FLAGS_MODULE {
            return None;
        }
        let word = self.flags_word(ty, span)?;
        match info.name.as_str() {
            "none" => Some(word.lit(0)),
            "all" => Some(word.lit(word.all())),
            _ => None,
        }
    }

    /// `core/indexset`'s `position<K>(k)` and `member<K>(p)`: the number a
    /// `derive Index` struct wraps, widened to a `U64`, and the struct
    /// wrapping a `U64` narrowed to its field. `None` for any other call.
    fn index_conversion(
        &self,
        id: FnId,
        resolved: &[Ty],
        args: &[typed::Expr],
        span: Span,
    ) -> Option<typed::Expr> {
        let info = self.tables().fn_info(id);
        if info.self_ty.is_some() || !info.intrinsic {
            return None;
        }
        let module = self.module_paths.get(info.module.index())?;
        if module != crate::compiler::semantics::resolve::INDEX_MODULE {
            return None;
        }
        let k = resolved.first()?;
        let (con, k_args) = match k.kind() {
            TyKind::Con(con, k_args) => (*con, k_args.to_vec()),
            _ => return None,
        };
        let prim = self.tables().index_prim(con)?;
        let arg = args.first()?.clone();
        let convert = |value: typed::Expr, from: Prim, to: Prim| -> Option<typed::Expr> {
            if from == to {
                return Some(value);
            }
            let name = if to == Prim::U64 {
                format!("to{}", to.name())
            } else {
                format!("wrapTo{}", to.name())
            };
            let method = self.tables().method(self.tables().prim_id(from), &name)?;
            let call = ExprKind::CallFn {
                func: typed::Callee {
                    id: method,
                    targs: Vec::new(),
                },
                args: vec![value],
            };
            Some(typed::Expr::new(call, self.tables().prim(to), span))
        };
        match info.name.as_str() {
            "position" => {
                let field = ExprKind::Field {
                    base: Box::new(arg),
                    index: FieldId::FIRST,
                };
                convert(
                    typed::Expr::new(field, self.tables().prim(prim), span),
                    prim,
                    Prim::U64,
                )
            }
            "member" => {
                let field = convert(arg, Prim::U64, prim)?;
                let lit = ExprKind::StructLit {
                    con,
                    targs: k_args,
                    fields: vec![field],
                };
                Some(typed::Expr::new(lit, *k, span))
            }
            _ => None,
        }
    }

    /// One `Flags` method, as operations on the word.
    fn flags_method(
        &mut self,
        word: crate::compiler::middle::flags::Word,
        method: &str,
        args: Vec<typed::Expr>,
    ) -> ExprKind {
        use typed::PrimOp;
        let e = match (method, args.as_slice()) {
            ("union", [a, b]) => word.op(PrimOp::BitOr, a.clone(), b.clone()),
            ("intersect", [a, b]) => word.op(PrimOp::BitAnd, a.clone(), b.clone()),
            ("symmetricDifference", [a, b]) => word.op(PrimOp::BitXor, a.clone(), b.clone()),
            ("difference" | "isSubsetOf", [a, b]) => {
                let outside = word.op(PrimOp::BitXor, b.clone(), word.lit(word.all()));
                let left = word.op(PrimOp::BitAnd, a.clone(), outside);
                if method == "difference" {
                    left
                } else {
                    word.test(PrimOp::Eq, left, word.lit(0))
                }
            }
            ("complement", [a]) => word.op(PrimOp::BitXor, a.clone(), word.lit(word.all())),
            ("isEmpty", [a]) => word.test(PrimOp::Eq, a.clone(), word.lit(0)),
            ("count", [a]) => return self.flags_count(word, a.clone()),
            _ => return ExprKind::Error,
        };
        e.kind
    }

    /// How many bits are set: one test per field, added up. The value is bound
    /// once, because each test reads it.
    fn flags_count(
        &mut self,
        word: crate::compiler::middle::flags::Word,
        a: typed::Expr,
    ) -> ExprKind {
        let int = self.tables().prim(Prim::I64);
        let span = word.span;
        let x = self.new_local("flags", word.ty, span);
        let read = || typed::Expr::new(ExprKind::Local(x), word.ty, span);
        let one =
            |v: u128| typed::Expr::new(ExprKind::Int(typed::Magnitude::new(v), false), int, span);
        let sum = (0..word.fields)
            .map(|i| {
                typed::Expr::new(
                    ExprKind::If {
                        cond: Box::new(word.bit(read(), i)),
                        then: Box::new(one(1)),
                        else_: Box::new(one(0)),
                    },
                    int,
                    span,
                )
            })
            .reduce(|acc, b| {
                typed::Expr::new(
                    ExprKind::Prim {
                        op: typed::PrimOp::Add,
                        prim: Prim::I64,
                        args: Box::new([acc, b]),
                    },
                    int,
                    span,
                )
            })
            .unwrap_or_else(|| one(0));
        let bind = typed::Pattern {
            kind: typed::PatKind::Bind {
                local: x,
                sub: None,
            },
            ty: word.ty,
            span,
        };
        ExprKind::Block {
            stmts: vec![typed::Stmt::Let {
                pattern: bind,
                value: a,
                span,
            }],
            tail: Some(Box::new(sum)),
        }
    }

    /// `derive Add for Meters` provides `Meters + Meters` and nothing else, so
    /// the unit safety the newtype exists for survives contact with
    /// arithmetic.
    ///
    /// The operation is field by field: `Point + Point` adds the `x`s and the
    /// `y`s, a primitive field with the primitive operation and any other
    /// field with its own type's `impl`, which checking proved each field has.
    /// The operands are bound first, since each field reads them.
    fn derived_operator(
        &mut self,
        (trait_id, method, op): (TraitId, MethodId, &str),
        recv: &Ty,
        mut args: Vec<typed::Expr>,
        span: Span,
    ) -> ExprKind {
        args.pop(); // the descriptor, which an operator does not need
        let con = recv
            .head()
            .or_ice("only a struct derives an arithmetic operator");
        let tycon = self.tables().tycon(con).clone();
        let TyDef::Struct { fields, .. } = &tycon.def else {
            self.diags.push(
                Diagnostic::templated("derive-operator-not-newtype", span)
                    .with_bind("type", tycon.name.clone())
                    .with_bind("operator", op),
            );
            return ExprKind::Error;
        };
        let targs = match recv.kind() {
            TyKind::Con(_, a) => a.to_vec(),
            _ => Vec::new(),
        };
        let binary = match op {
            "Add" => Some(typed::PrimOp::Add),
            "Subtract" => Some(typed::PrimOp::Sub),
            "Multiply" => Some(typed::PrimOp::Mul),
            "Divide" => Some(typed::PrimOp::Div),
            "Remainder" => Some(typed::PrimOp::Rem),
            _ => None,
        };
        // One field reads each operand once; any other count binds them, so each
        // is evaluated exactly once.
        let mut stmts = Vec::new();
        let operands: Vec<typed::Expr> = if fields.len() == 1 {
            args
        } else {
            args.into_iter()
                .map(|value| {
                    let local = self.new_local("operand", *recv, span);
                    stmts.push(typed::Stmt::Let {
                        pattern: typed::Pattern {
                            kind: typed::PatKind::Bind { local, sub: None },
                            ty: *recv,
                            span,
                        },
                        value,
                        span,
                    });
                    typed::Expr::new(ExprKind::Local(local), *recv, span)
                })
                .collect()
        };
        let field_tys: Vec<Ty> = fields
            .iter()
            .map(|f| substitute(&f.ty, &targs, None))
            .collect();
        let mut values = Vec::with_capacity(field_tys.len());
        for (i, inner) in field_tys.into_iter().enumerate() {
            let at = |kind| typed::Expr::new(kind, inner, span);
            let parts: Vec<typed::Expr> = operands
                .iter()
                .map(|operand| {
                    at(ExprKind::Field {
                        base: Box::new(operand.clone()),
                        index: FieldId::declared(i),
                    })
                })
                .collect();
            let prim = self.tables().as_prim(&inner).and_then(Prim::scalar);
            let value = match (prim, binary) {
                (Some(prim), Some(op)) => {
                    let [a, b]: [typed::Expr; 2] = parts
                        .try_into()
                        .ok()
                        .or_ice("a binary operator has two operands");
                    at(ExprKind::Prim {
                        op,
                        prim: prim.prim(),
                        args: Box::new([a, b]),
                    })
                }
                (Some(prim), None) => at(ExprKind::Unary {
                    op: typed::UnaryOp::Neg,
                    prim,
                    arg: Box::new(parts.into_iter().next().or_ice("`negate` has a receiver")),
                }),
                (None, _) => {
                    let kind =
                        self.resolve_trait_call(trait_id, method, inner, Vec::new(), parts, span);
                    at(kind)
                }
            };
            values.push(value);
        }
        let lit = ExprKind::StructLit {
            con,
            targs,
            fields: values,
        };
        if stmts.is_empty() {
            return lit;
        }
        ExprKind::Block {
            stmts,
            tail: Some(Box::new(typed::Expr::new(lit, *recv, span))),
        }
    }

    // -----------------------------------------------------------------------
    // Descriptors
    // -----------------------------------------------------------------------

    /// The path of the module a type is declared in, where it has one.
    ///
    /// `[T]`, a tuple and an `Option` payload are structural rather than
    /// declared, so they answer `None` and the functions derived for them stay
    /// in `root`.
    fn declaring_module(&self, ty: &Ty) -> Option<String> {
        declaring_module(self.tables(), &self.module_paths, ty).map(String::from)
    }

    /// [`Desc::Members`] at `IndexSet<k>`.
    fn members(&mut self, known: KnownIndexSet, k: Ty) -> Desc {
        let list = self.descriptor(&Ty::array(k));
        let to = self.request(Key::Fn(known.to_list, vec![k, Ty::UNIT]));
        let from = self.request(Key::Fn(known.of, vec![k, Ty::UNIT]));
        Desc::Members { list, to, from }
    }

    /// Interns a runtime type descriptor. Field names and variant names are
    /// what `show` needs; `equal` and `compare` need the shape.
    fn descriptor(&mut self, ty: &Ty) -> usize {
        if let Some(i) = self.desc_index.get(ty) {
            return *i;
        }
        // Reserve the slot first, so a recursive type terminates.
        let slot = self.desc_modules.len();
        self.desc_modules.push(self.declaring_module(ty));
        self.desc_index.insert(*ty, slot);

        let desc = match ty.kind() {
            TyKind::Unit => Desc::Unit,
            TyKind::Array(e) => Desc::Array(self.descriptor(e)),
            TyKind::Tuple(es) => Desc::Tuple(es.iter().map(|e| self.descriptor(e)).collect()),
            TyKind::Con(con, args) => {
                let checked = self.checked;
                let tycon = checked.tables.tycon(*con);
                match &tycon.def {
                    TyDef::Prim(p) => Desc::Prim(*p),
                    TyDef::Struct { fields, form } => match checked.tables.flags_word(*con) {
                        Some(prim) => {
                            let bool_desc = self.descriptor(&checked.tables.prim(Prim::Bool));
                            Desc::Flags {
                                name: tycon.name.clone(),
                                record: form.is_record(),
                                fields: fields
                                    .iter()
                                    .map(|f| DescField {
                                        name: f.name.clone(),
                                        ty: bool_desc,
                                        ghost: false,
                                    })
                                    .collect(),
                                prim,
                            }
                        }
                        None if let Some(known) = checked.index_set.filter(|k| k.con == *con) => {
                            self.members(known, args.first().copied().unwrap_or(Ty::ERROR))
                        }
                        None => {
                            let described: Dense<FieldId, DescField> = fields
                                .iter()
                                .map(|f| {
                                    let t = if f.ghost {
                                        Ty::UNIT
                                    } else {
                                        substitute(&f.ty, args, None)
                                    };
                                    DescField {
                                        name: f.name.clone(),
                                        ty: self.descriptor(&t),
                                        ghost: f.ghost,
                                    }
                                })
                                .collect();
                            Desc::Struct {
                                name: tycon.name.clone(),
                                record: form.is_record(),
                                fields: described,
                            }
                        }
                    },
                    // `Option` has no tag to read: `None` is `undefined` and
                    // `Some(x)` is `x`, so its descriptor says only what the
                    // payload is.
                    TyDef::Enum { .. } if self.tables().is_option(*con) => {
                        let payload = substitute(args.first().unwrap_or(&Ty::ERROR), args, None);
                        let inner = self.descriptor(&payload);
                        Desc::Option(inner)
                    }
                    TyDef::Enum { variants } => {
                        let vs: Dense<VariantId, DescVariant> = variants
                            .iter()
                            .map(|v| {
                                let fields = v.fields.map(|f| {
                                    let t = substitute(&f.ty, args, None);
                                    DescField {
                                        name: f.name.clone(),
                                        ty: self.descriptor(&t),
                                        ghost: false,
                                    }
                                });
                                DescVariant {
                                    name: v.name.clone(),
                                    record: v.record,
                                    fields,
                                }
                            })
                            .collect();
                        Desc::Enum {
                            name: tycon.name.clone(),
                            variants: vs,
                        }
                    }
                }
            }
            _ => Desc::Opaque("a value".into()),
        };
        self.descriptors.insert(slot, desc);
        slot
    }
}

// ---------------------------------------------------------------------------
// Where an instantiation moved `Self`
// ---------------------------------------------------------------------------

/// The parameter positions a declared **callback** type spells exactly `Self`
/// at, and nothing for any other type.
///
/// Read off the **trait's** declaration, which still holds `Ty::SelfTy`: by the
/// time a call reaches this pass its own types have had `Self` substituted
/// away, so the declaration is the only place left that says which positions
/// were `Self` to begin with.
///
/// **Exactly `Self`, and only in a parameter of a function type**, because that
/// is the whole of what [`Monomorphizer::rewrite_call_args`] can adapt: it
/// passes the receiver where the acceptor would have passed itself, and a
/// receiver is a value of one type rather than an element of a list of them or
/// a field of a struct of them. `[Self]`, `(Self, Int)` and a `Self` **result**
/// all answer nothing here, and no effect declares one — `Listen.listen`'s
/// `onRequest: fn(Self, Request) => Response` is the standard library's only
/// `Self`-spelled parameter.
/// The path of the module that declares `ty`'s constructor.
fn declaring_module<'p>(tables: &Tables, module_paths: &'p [String], ty: &Ty) -> Option<&'p str> {
    let con = ty.head()?;
    let module = tables.tycon(con).module;
    module_paths.get(module.index()).map(String::as_str)
}

fn self_positions(ty: &Ty) -> Vec<usize> {
    let TyKind::Fn(params, _) = ty.kind() else {
        return Vec::new();
    };
    params
        .iter()
        .enumerate()
        .filter(|(_, p)| matches!(p.kind(), TyKind::SelfTy))
        .map(|(i, _)| i)
        .collect()
}

// ---------------------------------------------------------------------------
// Rebuilding an implementation's type arguments
// ---------------------------------------------------------------------------
//
// A trait method call carries the type arguments of the *trait's* declaration
// of the method; the function that has to be instantiated is the *impl's*, and
// the two have different generic lists:
//
//   trait   Fs                          declares          fn readFile<>(…)
//   TraitMethod.generics                is                trait generics ++ method generics
//   impl<C: Fs> Fs for ReadOnly<C>      supplies          FnInfo.generics = impl generics ++ method generics
//
// So the method's own arguments carry over unchanged, and the impl's have to
// be read back off the receiver — `ReadOnly<HostFileSystem>` says `C = HostFileSystem`. That is
// a match of the impl's head against the receiver, and it is written as one
// here. It used to be arithmetic: take the receiver's arguments, append the
// method's, pad with `Ty::Unit` and truncate to the declared count. That is
// right exactly when the trait has no generics of its own and the impl head is
// the type constructor applied to its parameters in order — true of everything
// in the tree today — and every other shape came out as a silently wrong
// instantiation rather than as a diagnostic.

/// An `impl` generic the head never mentions, so no receiver can say what it
/// is. Reported at the call that would have been miscompiled.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Unbound(u32);

impl Unbound {
    fn note(&self) -> String {
        format!(
            "the implementation's type parameter {} is never mentioned in the type it is \
             written for, so the receiver does not say what it is",
            self.0
        )
    }

    /// What to do about it. The page's own fix — annotate the call — is the
    /// answer to the *other* thing it reports, a receiver whose type is not
    /// yet known; this one is not fixed at the call site at all.
    fn fix(&self) -> &'static str {
        "mention every one of the `impl`'s type parameters in the type it is written for, or \
         drop the ones it does not use"
    }
}

/// The type arguments to instantiate an `impl`'s method at.
///
/// `head` is the `impl`'s head in its own generic scope (`ReadOnly<C>` as
/// `Con(ReadOnly, [Param(0)])`), `recv` the concrete receiver, and
/// `method_targs` what the call site instantiated the *trait's* declaration of
/// the method at — the trait's generics followed by the method's. The `impl`'s
/// method has the `impl`'s `impl_generics` followed by those.
fn instance_targs(
    head: &Ty,
    recv: &Ty,
    impl_generics: usize,
    method_targs: &[Ty],
) -> Result<Vec<Ty>, Unbound> {
    let mut bound: Vec<Option<Ty>> = vec![None; impl_generics];
    match_head(head, recv, &mut bound)
        .then_some(())
        .or_ice("the checker refuses a receiver the `impl`'s head doesn't cover");
    let mut targs = Vec::with_capacity(impl_generics.saturating_add(method_targs.len()));
    for (i, slot) in bound.into_iter().enumerate() {
        match slot {
            Some(ty) => targs.push(ty),
            None => return Err(Unbound(i as u32)),
        }
    }
    targs.extend_from_slice(method_targs);
    Ok(targs)
}

/// Matches an `impl` head against a concrete receiver, binding the head's
/// parameters. Returns whether the two have the same shape; `bound` is
/// meaningful only when they do.
///
/// A parameter the head mentions twice — `impl<T> Pair<T, T>` — has to be
/// bound to the same type both times, which is why a bound slot is compared
/// rather than overwritten.
fn match_head(head: &Ty, recv: &Ty, bound: &mut [Option<Ty>]) -> bool {
    match (head.kind(), recv.kind()) {
        (TyKind::Param(i), _) => match bound.get_mut(*i as usize) {
            Some(slot @ None) => {
                *slot = Some(*recv);
                true
            }
            Some(Some(already)) => *already == *recv,
            // A parameter index past the impl's own generics: the head was
            // elaborated in a scope this call does not know about.
            None => false,
        },
        (TyKind::Con(a, xs), TyKind::Con(b, ys)) => {
            // One constructor has one arity.
            a == b && zip_match(xs, ys, bound)
        }
        (TyKind::Array(a), TyKind::Array(b)) => match_head(a, b, bound),
        // `&`, not `&&`: the checker refused every receiver a head doesn't
        // cover, so no part of one fails here, and `zip` stops at the shorter.
        (TyKind::Tuple(xs), TyKind::Tuple(ys)) => (xs.len() == ys.len()) & zip_match(xs, ys, bound),
        (TyKind::Fn(xs, a), TyKind::Fn(ys, b)) => {
            (xs.len() == ys.len()) & zip_match(xs, ys, bound) & match_head(a, b, bound)
        }
        (TyKind::Unit, TyKind::Unit) => true,
        // `Ty::Error` matches nothing on purpose: a poisoned receiver has
        // already been reported, and `imp.method` returning `None` is the arm
        // that catches it before this is reached.
        _ => false,
    }
}

fn zip_match(heads: &[Ty], recvs: &[Ty], bound: &mut [Option<Ty>]) -> bool {
    heads
        .iter()
        .zip(recvs)
        .all(|(h, r)| match_head(h, r, bound))
}

// ---------------------------------------------------------------------------
// Which intrinsics may be generic
// ---------------------------------------------------------------------------

/// The standard-library intrinsic keys whose declaration may be generic.
///
/// [`Monomorphizer::intrinsic_key`] builds a key out of the module, the type
/// and the name, and out of **nothing else** — the type arguments an instance
/// was requested at are not in it. One key names one runtime body, so every
/// instantiation of a generic intrinsic reaches the same body, and the type
/// stops at the boundary: `cli/runtime` is compiled once, against no Buri type
/// at all, and `runtime.js` is one function per key.
///
/// A generic intrinsic is therefore **type-erased at the call**, and anything
/// the runtime needs to know about the erased type has to arrive as a value.
/// There are exactly three ways it does, and each has a column of its own:
///
/// * the element **stride and retain glue** of
///   `backend::runtime_table::Extra::Element`
///   — every `core/list` entry;
/// * an **address**, for an argument whose type is a bare `T` and so has no
///   leaf list a C signature could name
///   (`backend::runtime_table::Entry::by_ref`);
/// * a **runtime descriptor** ([`Func::desc`]), which is the whole shape of a
///   type — `json.decode` and the two `core/testing/assert` entries.
///
/// A key whose erased parameter is only ever a **context** needs none of the
/// three: a `C: Allocator` appears in argument position, and rule 1 of the emission
/// order flattens an argument into its leaves whatever its type is. That is
/// most of this list, and it is still listed, because "the parameter happens to
/// be a context" is a fact about today's signature rather than a rule the next
/// author will re-derive.
///
/// **Anything not here is an `ice`**, from `intrinsic_key`. Adding a generic
/// intrinsic is therefore a deliberate two-line edit — the declaration, and a
/// row here — and the second line is where a reviewer asks which of the three
/// carries the type.
///
/// # The obligation the *call site* carries
///
/// The erasure is one half of the bargain. The other is that the type argument
/// written at the call is the type the value really has, because it is the
/// only record of it left: the layout of what comes back is generated from it,
/// and so is the walk that releases whatever a block holds. A parameter that
/// appears **only in what the entry answers** has nothing else to determine it,
/// and a caller that never looks inside the answer determines it with nothing —
/// the checker then resolves it to `()`, and a release generated for `()` frees
/// the block and lets go of nothing inside it. `core/actor`'s `stop` was
/// exactly that, and every undelivered message's payload leaked.
/// `semantics/inference.rs`'s `check_erased_calls` is where the call site is
/// now held to it, and `undetermined-type` is what it says.
///
/// Sorted, and asserted sorted, so a reader can find a key and a duplicate is
/// visible. `number.<Prim>.show` and `number.<Prim>.toJson` are **not** here: they
/// are one fact about every primitive rather than twenty-six, and
/// [`prim_show_or_to_json`] states it once.
/// The intrinsic keys that hand a **reactive cell** its value, and so the ones
/// whose `T` needs a comparison generated for it.
///
/// A list rather than a prefix test, for [`GENERIC_INTRINSICS`]'s reason: which
/// keys the graph keeps a value for is a fact about `cli/runtime/ui.rs`, and a
/// key that matched a pattern and had no row there would be a descriptor built
/// for nothing. `read` is not here — it stores nothing — and neither is `memo`,
/// whose answer has no cutoff at all (`ui/reactivity.buri`: a memo that
/// recomputed to the answer it had still runs what reads it).
pub const CELL_VALUE_KEYS: &[&str] = &[
    "host_testing.Headless.signal",
    "host_testing.Headless.write",
];

/// The standard-library functions a JavaScript engine answers itself, by
/// runtime key. Each has a body, which the native backends compile, and a
/// runtime function of the same name, which the JavaScript build calls in its
/// place: the engine's `String.prototype.normalize` and `\p{…}` say what the
/// body says at the same Unicode version, faster and without the body's
/// tables in the artifact.
///
/// Not `graphemes`: the ICU in macOS joins private-use U+F870 to U+F89F to
/// the scalar before them, so its `Intl.Segmenter` disagrees with the UCD's
/// rules there.
pub const ENGINE_KEYS: &[&str] = &[
    "str.normalize",
    "character.isPunctuation",
    "character.isPrintable",
];

/// The intrinsic keys that write a reactive cell, on every platform that has
/// one. Where the value's type reaches a hand-written `Equal`, the write is
/// handed [`Program::cell_equal`]'s comparison rather than comparing by shape.
pub const CELL_WRITE_KEYS: &[&str] = &["host.HostUi.write", "host_testing.Headless.write"];

const GENERIC_INTRINSICS: &[&str] = &[
    // `core/actor`'s ten, and between them they are a **fifth** carrier
    // rather than a use of the four above: *the block itself*.
    //
    // Every value these move is a one-element `[T]` — a message, a state, an
    // answer — and a `[T]` is `{ ptr, len }` whatever `T` is. So nothing about
    // the element crosses and nothing needs to: the runtime takes a reference
    // on the block, puts it in a queue or a slot, and hands that same reference
    // back. It never indexes one, never copies an element out of one, and never
    // frees one — `cli/runtime/rt.rs`'s `Held` is the whole of what it does
    // with it.
    //
    // That is what makes the erasure *complete* rather than merely tolerated.
    // A stride would be the wrong carrier here rather than a missing one: the
    // question a stride answers is "how wide is one element", and no body in
    // this family asks it. `core/actor`'s own `Carried<T>` wrapper is what
    // keeps the one degenerate case out — a zero-width element makes an empty
    // block with a null pointer, which is unreadable from Buri and would niche
    // an `Option<[T]>` to `.None`.
    "actor.mailboxClose",
    "actor.mailboxOpen",
    "actor.mailboxPop",
    "actor.mailboxPush",
    "actor.mailboxRest",
    "actor.replyOpen",
    "actor.replyPut",
    "actor.replyTake",
    "actor.statePut",
    "actor.stateTake",
    // `core/alloc`'s copy out of a scope. The carrier is a fifth one, beside
    // the stride, the by-address argument, the descriptor and the entry thunk:
    // a **per-type copy walk**, generated at the call site where the
    // instantiation is known (`stencil/glue.rs`'s `Helper::Walk`,
    // `llvm/emit.rs`'s `Unit::copy_out`). No runtime table row exists for it,
    // and none could — the archive is compiled once against no Buri type, and
    // "copy everything inside this value" is a question only a layout can
    // answer.
    "alloc.copyOut",
    // `core/bool` and `core/character`: `show` and `toJson` are minted by
    // `semantics::builtins` at every primitive and both name `C: Allocator`,
    // because rendering allocates. The type is in the key already.
    "bool.show",
    "bool.toJson",
    // `core/bytes`: five `C: Allocator` conversions. Every one of them answers a
    // `[U8]` or takes one, and the element type is fixed at `U8` — which is
    // why `runtime_table` gives them `Extra::None` and the stride is known.
    "bytes.f32ToBytes",
    "bytes.f64ToBytes",
    "bytes.fromUtf8",
    "bytes.fromUtf8Trusted",
    "bytes.toUtf8",
    "character.show",
    "character.toJson",
    // `core/crypto`'s two `C: Allocator` sealing entries. Every argument and
    // the result are `[U8]`, so `core/bytes`'s reasoning holds.
    "crypto.chacha20Poly1305Open",
    "crypto.chacha20Poly1305Seal",
    // The reactive slot a scope reads, as `host.HostUi.read` does.
    "effect.Scope.read",
    // `Tasks.parallel<C, A, B>` — the closure trampoline's second key, and the
    // one it was built for. It is on this list by A4's rule, and not as an
    // exception to it: an
    // entry lands alongside the carriers that make it sound, and this one has
    // both of the two a step needs.
    //
    // `C` — the caller's context, which every step is handed — needs no carrier
    // at all: it is `Arg::Dropped` in both native tables and crosses nothing.
    // What it reaches is the state record the entry thunk reads, which is
    // generated here where `C` is known, so the erasure this list asserts is
    // about `A` and `B` exactly as it was before the parameter existed.
    //
    //  * **Two strides**, `[A]`'s and `[B]`'s, which `middle::layout` computed
    //    and which are immediates at the call site. A `map` reads one element
    //    type and writes another, so one stride would be the wrong carrier
    //    rather than a narrow one.
    //  * **A function the backend generated** — the entry thunk, emitted where
    //    `A` and `B` are known, which is the only thing that can call a Buri
    //    closure from C. It is `Extra::Element`'s retain glue answering a
    //    harder question: not "what does one element hold" but "how is one
    //    closure called".
    //
    // Nothing about `A` or `B` reaches `cli/runtime/rt.rs`. It walks bytes at a
    // stride and calls a pointer, which is what every generic entry in the
    // archive does. D1 refused this key and said why — it supplied none of the
    // carriers, so an entry then would have asserted an erasure nobody had
    // established. D2 built them; this commit is the one that uses them.
    "host.HostTasks.parallel",
    // `platform/host`'s two reactive impls, on JS. `Ui.signal<T>`/`read<T>` name
    // a slot in the host's own table by `Int`, and the value never crosses in
    // a shape the runtime reads: `runtime.js` stores whatever it was handed.
    "host.HostUi.memo",
    "host.HostUi.read",
    "host.HostUi.signal",
    "host.HostUi.write",
    "host.HostWatch.read",
    // `platform/effect/testing`'s scheduler, which is `host.HostTasks.parallel`'s
    // entry read once more: the same two strides and the same generated entry
    // thunk, because the double drives the same trampoline. A test double that
    // reached its steps some other way would be testing a different mechanism
    // from the one that ships.
    // The same reactive slots at the headless test host. `host_testing.mount`
    // is the renderer `render`'s Buri body reaches, and its `C` is dropped,
    // occurring only inside the `Node<C>` it walks and the walk closure it
    // drives.
    "host_testing.Headless.memo",
    "host_testing.Headless.read",
    "host_testing.Headless.signal",
    "host_testing.Headless.write",
    "host_testing.Observer.read",
    "host_testing.ParallelTasks.parallel",
    "host_testing.TestTasks.parallel",
    "host_testing.mount",
    // The one operation whose subject is in neither a parameter nor the
    // receiver: `decode` is asked for a `T` and handed a `Json`. `T` reaches
    // the runtime as a descriptor, built in `build_fn`.
    "json.decode",
    // `core/lazy`'s `load`, and the one entry here that needs **no** carrier,
    // because no runtime is reached: `middle::chunks` rewrites every call to
    // this key before a backend sees one — into the argument itself where
    // nothing can be split, and into a chunk node where something can. The key
    // is how that pass recognises the call, and it is the whole of what the key
    // is for.
    "lazy.load",
    // `core/list`. Every entry here is generic in the element type, because
    // the whole module is `impl<T> [T]`, and every one of them gets its stride
    // and glue from `Extra::Element` (`runtime_table`) — `push` and `repeat`
    // additionally pass their bare `T` by address.
    "list.all",
    "list.any",
    "list.at",
    "list.concat",
    "list.count",
    "list.drop",
    "list.empty",
    "list.filter",
    "list.filterCtx",
    "list.filterMap",
    "list.filterMapCtx",
    "list.find",
    "list.findIndex",
    "list.flatten",
    "list.fold",
    "list.foldCtx",
    "list.foldResult",
    "list.foldResultCtx",
    "list.get",
    "list.insertAt",
    "list.join",
    "list.length",
    "list.map",
    "list.mapCtx",
    "list.push",
    "list.range",
    "list.removeAt",
    "list.repeat",
    "list.replaceAt",
    "list.reverse",
    "list.slice",
    "list.sortBy",
    "list.take",
    "list.zip",
    // `core/map`'s claim of its table and its splices, generic in the element
    // type and given its stride and glue by `Extra::Owned` (`runtime_table`).
    "map.exchangeAt",
    "map.insertAt",
    "map.putAt",
    "map.removeAt",
    "map.replaceAt",
    "map.swapRemove",
    "map.takeAt",
    // `Bounded`'s two, which take no argument at all and are generic in their
    // *return* type. Neither backend emits a call: both open-code the constant
    // from the destination's own width (`stencil/emit.rs`, `js/intrinsics.rs`),
    // so the erasure is repaired by there being no runtime call to erase into.
    "number.maxValue",
    "number.minValue",
    // `core/orderedmap`'s child swap, which runs `map.exchangeAt`'s body.
    "orderedmap.exchangeAt",
    // `core/platforms/testing/state`, carried the way `host_testing.Headless`'s
    // value is: a stride, a retain and a release, for the whole value
    // (`runtime_table`'s `Entry::whole_value`).
    "platforms_testing_state.stateNew",
    "platforms_testing_state.statePut",
    "platforms_testing_state.stateRead",
    "platforms_testing_state.stateTake",
    // `core/str`. Every one names `C: Allocator` for the block it builds and
    // nothing else; `Str` is three leaves at every instantiation, so there is
    // no element pair to supply and `runtime_table` gives them `Extra::None`.
    "str.chars",
    "str.concat",
    "str.format",
    "str.fromChars",
    "str.fromFloat",
    "str.fromInt",
    "str.lines",
    "str.padEnd",
    "str.padStart",
    "str.repeat",
    "str.replace",
    "str.show",
    "str.split",
    "str.splitAny",
    "str.toJson",
    "str.toLower",
    "str.toUpper",
    "str.words",
    // `core/tasks`'s scopes. The `core/actor` argument, at a second family: a
    // spawned task crosses as a one-element `[Carried<fn(C) => ()>]`, the
    // runtime takes a reference on the block and hands that same reference
    // back, and nothing about the closure is described to it. There is no
    // stride here for the same reason there is none there — no body asks how
    // wide an element is — and `core/tasks`'s own `Carried<T>` keeps the
    // degenerate empty block out.
    //
    // The four that are generic only in the *context* are on this list for
    // `actor.replyOpen`'s reason: `C` is a type parameter, so the key is
    // generic even where nothing about it crosses, and the list is the record
    // that somebody looked.
    "tasks.checkpoint",
    "tasks.scopeBeside",
    "tasks.scopeClaim",
    "tasks.scopeEnter",
    "tasks.scopeOpen",
    "tasks.scopePush",
    "tasks.scopeRan",
    "tasks.scopeRound",
    "tasks.scopeSpare",
    "tasks.scopeTaskAt",
    // The timers' two are generic in the context alone: it crosses inside the
    // kept handler's record, which the backend builds where `C` is known.
    "tasks.timerStart",
    "tasks.timerStop",
    // The test runner's two. Both render values the program never rendered
    // itself, so both are given a descriptor in `build_fn` — the `desc` field
    // on `Func` exists for exactly these.
    "testing_assert.failExpected",
    "testing_assert.report",
    // `ui_node.mount` is generic in the *context* alone, as `host_testing.mount`
    // is: its `C` is dropped, occurring only inside the `Node<C>` it walks and
    // the walk closure it drives.
    "ui_node.mount",
    // `mountIn` is `mount` inside a named element, generic the same way.
    "ui_node.mountIn",
    // The region rebuild's walk is `renderInto` once more, so its `C` is dropped
    // for the same reason `mount`'s is — it occurs only inside the `Node<C>` it
    // re-walks and the walk closure it drives.
    "ui_node.rebuildRegion",
    // The keyed list's reconcile drives the row body, a walk whose `C` is
    // dropped exactly as `rebuildRegion`'s is: it occurs only inside the closure
    // the runtime drives to build a row, never in a value that crosses.
    "ui_node.reconcile",
    // `registerEdge` keeps an `onHover`'s or an `onFocus`'s edge, a
    // `fn(C, Event) => ()`, its `C` dropped the same way `registerPress`'s is.
    "ui_node.registerEdge",
    // `registerFollow` keeps a route link's `fn(C, Str) => ()` on the anchor,
    // its `C` dropped the same way a walk's is — the runtime fires it, never a
    // value that crosses.
    "ui_node.registerFollow",
    // `registerKey` keeps an `onKey`'s `fn(C, Event) => ()`, its `C` dropped the
    // same way `registerPress`'s is.
    "ui_node.registerKey",
    // `registerOutside` keeps an `onPressOutside`'s `fn(C, Event) => ()` on the
    // document, its `C` dropped the same way `registerPress`'s is.
    "ui_node.registerOutside",
    // `registerPick` keeps a file picker's `fn(C, Event) => ()`, its `C` dropped
    // the same way `registerPress`'s is.
    "ui_node.registerPick",
    // `registerPointer` keeps a pointer handler's `fn(C, Event) => ()`, its `C`
    // dropped the same way `registerPress`'s is.
    "ui_node.registerPointer",
    // `registerPress` keeps a `fn(C, Event) => ()` on an element; its `C` is
    // dropped exactly as a walk's is, occurring only inside the handler the
    // runtime fires, never in a value that crosses.
    "ui_node.registerPress",
    // `ui/web`, and all four are generic in the *context* alone. Each takes
    // the page's context, which the runtime hands to the tree's row builders
    // as `mount` does, and nothing else of `C` reaches the runtime.
    "ui_web.render",
    "ui_web.resume",
    "ui_web.resumeIn",
    "ui_web.state",
];

/// Whether a generic intrinsic named `key` is one the erasure has been thought
/// about for. See [`GENERIC_INTRINSICS`].
fn generic_intrinsic_allowed(key: &str) -> bool {
    GENERIC_INTRINSICS.contains(&key) || prim_show_or_to_json(key)
}

/// `number.I64.show`, `number.F64.toJson` and their siblings: the two generic methods
/// `semantics::builtins` mints at every primitive, for every primitive whose
/// defining module is `core/number` and whose key therefore carries the type.
///
/// Read off `Prim::all()` rather than written out, for the reason
/// `backend::intrinsic_keys::derive_key` is: the family is *every* primitive,
/// and a hand-written list of thirteen is a list that can be short by one.
/// Both methods name `C: Allocator` and nothing else — the type they are at is in
/// the key, which is what `short != "number"` in `intrinsic_key` arranges.
fn prim_show_or_to_json(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("number.") else {
        return false;
    };
    let (ty, op) = rest.split_once('.').unwrap_or((rest, ""));
    matches!(op, "show" | "toJson") && Prim::all().iter().any(|p| p.name() == ty)
}

/// The subject and the descriptor of an intrinsic's argument list, dropping
/// everything between them. `structural_call` appends the descriptor last, so
/// this is never empty on the paths that call it.
fn value_and_descriptor(all: &[typed::Expr]) -> Vec<typed::Expr> {
    match (all.first(), all.last()) {
        (Some(value), Some(desc)) => vec![value.clone(), desc.clone()],
        _ => Vec::new(),
    }
}

fn is_prim(tables: &Tables, con: TyConId) -> bool {
    matches!(tables.tycon(con).def, TyDef::Prim(_))
}

/// The first segment of an intrinsic key: the module path with `core/`
/// dropped and `/` as `_`, so `core/str` is `str` and `ui/node` is
/// `ui_node`.
///
/// Three modules moved when effects left `core/`, and each keeps the key it
/// had: `platform/host` is `host`, `platform/effect/testing` is
/// `host_testing` and `platform/effect` is `effect`. The keys are what every
/// backend's runtime table, `runtime.js` and `middle::rc::suspends` are
/// written against, and a module moving is no reason for any of them to.
/// `platform/effect` and `platform/effect/testing` merged into the last two, so their keys took
/// the merged module's: `effect.Scope.read`, `host_testing.render`.
pub fn runtime_module_key(module: &str) -> String {
    // A repository platform's `platform.buri` keys by its label: the methods
    // there are its `js` file's, `//platform/cloudflare_worker.HostKv.get`.
    if let Some(label) = module
        .strip_suffix("/platform.buri")
        .filter(|_| module.starts_with("//"))
    {
        return label.to_string();
    }
    match module {
        "platform/host" => String::from("host"),
        "platform/effect/testing"
        | "platform/effect/testing/ui"
        | "platform/effect/testing/world" => String::from("host_testing"),
        "platform/effect" => String::from("effect"),
        _ => module
            .strip_prefix("core/")
            .unwrap_or(module)
            .replace('/', "_"),
    }
}

/// A type argument as an instantiation symbol hashes it: its `Debug` form,
/// except that a type or trait is spelled by its module and name, and a
/// context type by its bindings, rather than by an id.
///
/// An id comes from a counter over the whole check, so it depends on what
/// else the compilation holds. Adding one `context { ... }` renumbered every
/// context minted after it, and a program checked with others got other ids
/// than one checked alone. Hashing the ids renamed every instance reachable
/// from those types, so the program's bytes depended on what else was built,
/// and every renamed symbol missed the `codegen` cache. A name moves only when
/// the type does.
struct Mangled<'a>(&'a Ty, &'a Tables, &'a [String]);

impl<'a> std::fmt::Debug for Mangled<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Mangled(ty, tables, paths) = *self;
        let each = |xs: &'a [Ty]| -> Vec<Mangled<'a>> {
            xs.iter().map(|x| Mangled(x, tables, paths)).collect()
        };
        let path = |m: ModuleId| paths.get(m.index()).map_or("", String::as_str);
        match ty.kind() {
            TyKind::Ctx(id, _) => {
                let bound = field_types(tables, ty);
                let bindings: Vec<(String, Mangled)> = tables
                    .ctx_type(*id)
                    .bindings
                    .iter()
                    .zip(&bound)
                    .map(|((t, _), ty)| {
                        let info = tables.trait_(*t);
                        let name = format!("{}.{}", path(info.module), info.name);
                        (name, Mangled(ty, tables, paths))
                    })
                    .collect();
                f.debug_tuple("Ctx").field(&bindings).finish()
            }
            TyKind::Con(id, xs) => {
                let con = tables.tycon(*id);
                f.debug_tuple("Con")
                    .field(&path(con.module))
                    .field(&con.name)
                    .field(&each(xs))
                    .finish()
            }
            TyKind::Array(e) => f
                .debug_tuple("Array")
                .field(&Mangled(e, tables, paths))
                .finish(),
            TyKind::Tuple(es) => f.debug_tuple("Tuple").field(&each(es)).finish(),
            TyKind::Fn(ps, r) => f
                .debug_tuple("Fn")
                .field(&each(ps))
                .field(&Mangled(r, tables, paths))
                .finish(),
            other => other.fmt(f),
        }
    }
}

fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    push_symbol(&mut out, s);
    out
}

/// Appends `s` with each character a symbol may not hold replaced by `_`.
/// Most names need nothing replaced, and those are copied whole rather than
/// decoded a character at a time.
fn push_symbol(out: &mut String, s: &str) {
    if s.bytes().all(symbol_byte) {
        out.push_str(s);
    } else {
        out.extend(s.chars().map(|c| {
            if u8::try_from(c).is_ok_and(symbol_byte) {
                c
            } else {
                '_'
            }
        }));
    }
}

/// Whether a symbol may hold the character `b`.
fn symbol_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// A short, deterministic tag distinguishing two instantiations of one
/// function.
///
/// It is taken over the `Debug` form of the type arguments ([`Mangled`]),
/// which names each type by its module and name. Two builds of the same
/// sources agree, whatever else each compilation holds. Two builds under
/// *different toolchains* need not, and `golden_javascript` re-records when
/// that happens.
///
/// A context is spelled by its bindings, effects and bound types both, and not
/// by `types::show`, which prints every context as `a context`. Two contexts
/// binding the same effects to different implementations get different symbols;
/// `golden_javascript::generics_over_different_contexts_do_not_share_a_symbol`
/// is the test that says so.
pub fn short_hash(s: &str) -> String {
    base36_hash(s, TAG_DIGITS)
}

/// The width of an instantiation tag: 36^6 = 2,176,782,336 values. See
/// [`Monomorphizer::instantiation`] for what that is worth and when it is not
/// enough.
const TAG_DIGITS: usize = 6;

/// The width of the tag two instantiations that met take instead: 36^12 =
/// 4.7e18, the low 62 bits of the 64 the hash has. A thirteenth digit would
/// only carry the two bits above 36^12 that a `u64` still holds, and no
/// program has enough instantiations for them to matter.
const WIDE_DIGITS: usize = 12;

/// `digits` base-36 digits of the FNV-1a hash of `s`.
fn base36_hash(s: &str, digits: usize) -> String {
    base36(fnv1a(FNV1A, s.as_bytes()), digits)
}

/// The low `digits` base-36 digits of `h`, least significant first.
///
/// Least significant first is what makes the wide tag an extension of the
/// short one rather than a different string: the first six digits of a
/// twelve-digit tag are the six-digit tag, which is why a widened symbol
/// cannot equal any other instantiation's short one.
#[expect(
    clippy::indexing_slicing,
    reason = "`h % 36` is a digit of a base-36 numeral and the alphabet is the 36 characters it names"
)]
fn base36(mut h: u64, digits: usize) -> String {
    let mut out = String::new();
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    for _ in 0..digits {
        out.push(alphabet[(h % 36) as usize] as char);
        h /= 36;
    }
    out
}

fn pat_uses_ghost(tables: &Tables, pat: &typed::Pattern) -> bool {
    match &pat.kind {
        PatKind::Struct { con, fields } => fields.iter().any(|fp| {
            (tables.tycon(*con).fields().get(fp.index).ghost
                && !matches!(fp.pattern.kind, PatKind::Wild))
                || pat_uses_ghost(tables, &fp.pattern)
        }),
        PatKind::Variant { fields, .. } => {
            fields.iter().any(|fp| pat_uses_ghost(tables, &fp.pattern))
        }
        PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().any(|p| pat_uses_ghost(tables, p)),
        PatKind::Array { elems, .. } => elems.iter().any(|p| pat_uses_ghost(tables, p)),
        PatKind::Bind { sub: Some(sub), .. } => pat_uses_ghost(tables, sub),
        PatKind::Wild
        | PatKind::Bind { sub: None, .. }
        | PatKind::Int(..)
        | PatKind::Float(_)
        | PatKind::Number { .. }
        | PatKind::Str(_)
        | PatKind::Char(_)
        | PatKind::Bool(_)
        | PatKind::Unit
        | PatKind::Error => false,
    }
}

fn expr_is_proof_only(tables: &Tables, expr: &typed::Expr) -> bool {
    let mut found = false;
    typed::walk(expr, &mut |e| match &e.kind {
        ExprKind::Forall(_) | ExprKind::Old(_) => found = true,
        ExprKind::Field { base, index } => {
            found |= match base.ty.kind() {
                TyKind::Con(con, _) => tables.tycon(*con).fields().get(*index).ghost,
                _ => false,
            };
        }
        ExprKind::Match { arms, .. } => {
            found |= arms.iter().any(|arm| pat_uses_ghost(tables, &arm.pattern));
        }
        ExprKind::Block { stmts, .. } => {
            found |= stmts
                .iter()
                .filter_map(typed::Stmt::as_let)
                .any(|(pat, _)| pat_uses_ghost(tables, pat));
        }
        _ => {}
    });
    found
}

fn contract_guard_if(cond: typed::Expr, intrinsic: &str, span: Span) -> typed::Expr {
    typed::Expr {
        kind: ExprKind::If {
            cond: Box::new(cond),
            then: Box::new(typed::Expr {
                kind: ExprKind::Unit,
                ty: Ty::UNIT,
                span,
            }),
            else_: Box::new(typed::Expr {
                kind: ExprKind::Intrinsic {
                    name: Name::new(intrinsic),
                    targs: Box::new([]),
                    args: Vec::new(),
                },
                ty: Ty::UNIT,
                span,
            }),
        },
        ty: Ty::UNIT,
        span,
    }
}

fn remap_pat_locals(pat: &mut typed::Pattern, map: &HashMap<LocalId, LocalId>) {
    match &mut pat.kind {
        PatKind::Bind { local, sub } => {
            *local = map.get(local).copied().unwrap_or(*local);
            sub.iter_mut().for_each(|s| remap_pat_locals(s, map));
        }
        PatKind::Tuple(ps) | PatKind::Or(ps) => {
            for p in ps {
                remap_pat_locals(p, map);
            }
        }
        PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
            for f in fields {
                remap_pat_locals(&mut f.pattern, map);
            }
        }
        PatKind::Array { elems, rest, .. } => {
            for p in elems {
                remap_pat_locals(p, map);
            }
            if let typed::ArrayRest::Bound(l) = rest {
                *l = map.get(l).copied().unwrap_or(*l);
            }
        }
        PatKind::Wild
        | PatKind::Int(..)
        | PatKind::Float(_)
        | PatKind::Number { .. }
        | PatKind::Str(_)
        | PatKind::Char(_)
        | PatKind::Bool(_)
        | PatKind::Unit
        | PatKind::Error => {}
    }
}

fn remap_expr_locals(expr: &mut typed::Expr, map: &HashMap<LocalId, LocalId>) {
    match &mut expr.kind {
        ExprKind::Local(l) => {
            *l = map.get(l).copied().unwrap_or(*l);
        }
        ExprKind::Lambda {
            params,
            body,
            captures,
        } => {
            for p in params {
                *p = map.get(p).copied().unwrap_or(*p);
            }
            for c in captures {
                *c = map.get(c).copied().unwrap_or(*c);
            }
            remap_expr_locals(body, map);
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match s {
                    typed::Stmt::Let { pattern, value, .. } => {
                        remap_pat_locals(pattern, map);
                        remap_expr_locals(value, map);
                    }
                    typed::Stmt::Expr(e) => remap_expr_locals(e, map),
                }
            }
            tail.iter_mut().for_each(|t| remap_expr_locals(t, map));
        }
        ExprKind::Match { scrutinee, arms } => {
            remap_expr_locals(scrutinee, map);
            for arm in arms {
                remap_pat_locals(&mut arm.pattern, map);
                arm.guard.iter_mut().for_each(|g| remap_expr_locals(g, map));
                remap_expr_locals(&mut arm.body, map);
            }
        }
        _ => {
            typed::children_mut(expr, &mut |child| remap_expr_locals(child, map));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // Rebuilding an implementation's type arguments
    // -----------------------------------------------------------------------
    //
    // The inputs are two types, a count and a list, so the cases are
    // written as those rather than as Buri source: the shapes that matter
    // include ones no program in the tree spells, which is the reason the old
    // arithmetic survived as long as it did.

    fn p0() -> Ty {
        Ty::param(0)
    }
    fn p1() -> Ty {
        Ty::param(1)
    }

    /// A type constructor id, named for what a test means by it.
    fn con(id: usize, args: Vec<Ty>) -> Ty {
        Ty::con(Prim::all()[id].con(), args)
    }

    fn int() -> Ty {
        con(1, vec![])
    }

    fn string() -> Ty {
        con(2, vec![])
    }

    /// Shape one: neither the `impl` nor the method is generic. Every `impl`
    /// in `platform/host` is this — `impl FileSystemRead for HostFileSystem`, reached as
    /// `fs.readText(ctx, p)` and dispatched on `ctx`.
    #[test]
    fn a_plain_impl_of_a_plain_method_instantiates_at_nothing() {
        let host_fs = con(10, vec![]);
        let got = instance_targs(&host_fs, &host_fs, 0, &[]);
        assert_eq!(got, Ok(Vec::new()));
    }

    /// Shape two: the method has generics of its own and the `impl` has none.
    /// `impl Show for Order { fn show<C: Allocator>(self, ctx: C): Str }` — the
    /// call site's `C` carries over untouched.
    #[test]
    fn a_method_generic_carries_over_from_the_call_site() {
        let order = con(11, vec![]);
        let got = instance_targs(&order, &order, 0, &[int()]);
        assert_eq!(got, Ok(vec![int()]));
    }

    /// Shape three: the `impl` head is generic and the method is not.
    /// `impl<C: Fs> Fs for Guarded<C>` — an attenuating wrapper over any
    /// filesystem — reached as `Guarded<HostFileSystem>`. The old arithmetic got this
    /// one right by
    /// coincidence — the receiver's arguments happened to be the impl's, in
    /// order.
    #[test]
    fn an_impl_generic_is_read_off_the_receiver() {
        let host_fs = con(10, vec![]);
        let head = con(12, vec![p0()]);
        let recv = con(12, vec![host_fs]);
        let got = instance_targs(&head, &recv, 1, &[]);
        assert_eq!(got, Ok(vec![host_fs]));
    }

    /// Shape four: both. The impl's generics come first and the method's
    /// second, which is the order `register_impl_body` builds `FnInfo.generics`
    /// in.
    #[test]
    fn an_impl_generic_and_a_method_generic_split_at_the_declared_count() {
        let head = con(12, vec![p0()]);
        let recv = con(12, vec![int()]);
        let got = instance_targs(&head, &recv, 1, &[string()]);
        assert_eq!(got, Ok(vec![int(), string()]));
    }

    /// The head need not be the constructor applied to its parameters in
    /// order, which is the assumption the arithmetic was built on. Nothing in
    /// the tree writes one of these yet, and the language admits them.
    #[test]
    fn a_head_that_reorders_or_nests_its_parameters_still_matches() {
        let head = con(13, vec![Ty::array(p1()), p0()]);
        let recv = con(13, vec![Ty::array(string()), int()]);
        let got = instance_targs(&head, &recv, 2, &[]);
        assert_eq!(got, Ok(vec![int(), string()]));
    }

    /// A head that pins an argument rather than abstracting over it —
    /// `impl Show for Pair<Int, T>` — binds one parameter, not two.
    #[test]
    fn a_partly_concrete_head_binds_only_what_it_abstracts_over() {
        let head = con(13, vec![int(), p0()]);
        let recv = con(13, vec![int(), string()]);
        assert_eq!(instance_targs(&head, &recv, 1, &[]), Ok(vec![string()]));

        let other = con(13, vec![string(), string()]);
        assert!(!match_head(&head, &other, &mut [None]));
    }

    /// One parameter used twice has to be bound to one type.
    #[test]
    fn a_parameter_the_head_repeats_is_bound_once() {
        let head = con(13, vec![p0(), p0()]);
        let same = con(13, vec![int(), int()]);
        assert_eq!(instance_targs(&head, &same, 1, &[]), Ok(vec![int()]));

        let different = con(13, vec![int(), string()]);
        assert!(!match_head(&head, &different, &mut [None]));
    }

    /// The case the `Ty::Unit` padding used to swallow: an `impl` generic the
    /// head never mentions. The old code produced `[C, Unit]` — the method's
    /// argument bound to the impl's parameter and the method's own left as
    /// unit — and compiled it.
    #[test]
    fn an_impl_generic_the_head_never_mentions_is_reported() {
        let point = con(11, vec![]);
        assert_eq!(instance_targs(&point, &point, 1, &[int()]), Err(Unbound(0)));
    }

    /// A receiver of another type constructor entirely. `impls` is keyed by
    /// head constructor so this is unreachable from a call today; it is the
    /// property the match is asserting, and asserting it is what makes the
    /// key's guarantee checkable rather than assumed.
    #[test]
    fn a_receiver_of_another_type_does_not_match() {
        let head = con(12, vec![p0()]);
        let recv = con(13, vec![int()]);
        assert!(!match_head(&head, &recv, &mut [None]));
    }

    // -----------------------------------------------------------------------
    // Which intrinsics may be generic
    // -----------------------------------------------------------------------
    //
    // `intrinsic_key` reports a key outside the list with `ice`, which exits
    // the process — so these test the predicate it asks rather than the call,
    // which is also the only half a new key's author has to get right.

    /// The list, pinned. A key added to `GENERIC_INTRINSICS` and not here is a
    /// failing test, which is the point: erasing a *new* type at the runtime
    /// boundary should be a line in a review rather than a silent consequence
    /// of writing `fn f<T>(…);` in a standard-library module.
    ///
    /// Written as one string rather than as a second `&[&str]` so that the
    /// duplication is legible at a glance instead of being seventy lines that
    /// look like the constant and might not be it.
    const PINNED: &str = "\
        actor.mailboxClose actor.mailboxOpen actor.mailboxPop \
        actor.mailboxPush actor.mailboxRest actor.replyOpen actor.replyPut actor.replyTake \
        actor.statePut actor.stateTake \
        alloc.copyOut \
        bool.show bool.toJson \
        bytes.f32ToBytes bytes.f64ToBytes bytes.fromUtf8 bytes.fromUtf8Trusted bytes.toUtf8 \
        character.show character.toJson \
        crypto.chacha20Poly1305Open crypto.chacha20Poly1305Seal \
        effect.Scope.read \
        host.HostTasks.parallel \
        host.HostUi.memo host.HostUi.read host.HostUi.signal host.HostUi.write \
        host.HostWatch.read \
        host_testing.Headless.memo host_testing.Headless.read \
        host_testing.Headless.signal host_testing.Headless.write \
        host_testing.Observer.read host_testing.ParallelTasks.parallel \
        host_testing.TestTasks.parallel \
        host_testing.mount \
        json.decode \
        lazy.load \
        list.all list.any list.at list.concat list.count list.drop list.empty \
        list.filter list.filterCtx list.filterMap list.filterMapCtx list.find \
        list.findIndex list.flatten \
        list.fold list.foldCtx list.foldResult list.foldResultCtx list.get \
        list.insertAt list.join list.length list.map list.mapCtx list.push \
        list.range list.removeAt \
        list.repeat list.replaceAt list.reverse list.slice list.sortBy list.take list.zip \
        map.exchangeAt map.insertAt map.putAt map.removeAt \
        map.replaceAt map.swapRemove map.takeAt \
        number.maxValue number.minValue \
        orderedmap.exchangeAt \
        platforms_testing_state.stateNew platforms_testing_state.statePut \
        platforms_testing_state.stateRead platforms_testing_state.stateTake \
        str.chars str.concat str.format str.fromChars str.fromFloat \
        str.fromInt str.lines str.padEnd str.padStart str.repeat str.replace \
        str.show str.split str.splitAny str.toJson str.toLower str.toUpper str.words \
        tasks.checkpoint tasks.scopeBeside tasks.scopeClaim tasks.scopeEnter \
        tasks.scopeOpen tasks.scopePush tasks.scopeRan tasks.scopeRound \
        tasks.scopeSpare tasks.scopeTaskAt tasks.timerStart tasks.timerStop \
        testing_assert.failExpected testing_assert.report \
        ui_node.mount ui_node.mountIn ui_node.rebuildRegion \
        ui_node.reconcile ui_node.registerEdge ui_node.registerFollow ui_node.registerKey \
        ui_node.registerOutside \
        ui_node.registerPick ui_node.registerPointer ui_node.registerPress \
        ui_web.render ui_web.resume ui_web.resumeIn ui_web.state";

    #[test]
    fn the_generic_intrinsics_are_exactly_these() {
        let pinned: Vec<&str> = PINNED.split_whitespace().collect();
        assert_eq!(GENERIC_INTRINSICS, pinned.as_slice());
    }

    /// Sorted and without repeats, so that a reader can find a key and a
    /// second copy of one is visible in the diff rather than harmless.
    #[test]
    fn the_list_is_sorted_and_has_no_duplicates() {
        let mut sorted: Vec<&str> = GENERIC_INTRINSICS.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            GENERIC_INTRINSICS,
            sorted.as_slice(),
            "the list is not in order"
        );
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            GENERIC_INTRINSICS.len(),
            "the list repeats a key"
        );
    }

    /// The whole of the slice: a generic intrinsic nobody wrote a rule for is
    /// refused. Each of these is a plausible next entry in the module it names
    /// — `core/list` gaining a `chunk`, `core/tasks` gaining the `parallel`
    /// the concurrency work wants — and each would be type-erased at the
    /// boundary with nothing carrying the element type across.
    ///
    /// **`tasks.parallel` is refused, and `core/tasks` exists.** That module's
    /// `parallel` is ordinary Buri — it forwards to the effect method — so it
    /// is a `Body`, not an `Intrinsic`, and this key is never minted. It stays
    /// here because it is the shape a later slice would reach for if it moved
    /// the forwarding into the runtime, and the answer would still be no until
    /// that slice brought a carrier with it. The key that *is* minted is
    /// `host.HostTasks.parallel`, which is on the list — with two strides and a
    /// generated entry thunk behind it, in the commit that put them there.
    #[test]
    fn a_generic_intrinsic_outside_the_list_is_refused() {
        for key in [
            "list.chunk",
            "tasks.parallel",
            "str.splitInto",
            "host.HostUi.observe",
            "json.encodeAs",
            // Near-misses of entries that *are* on the list: the rule matches
            // a key, not a module or a name.
            "list.mapCtx2",
            "listx.map",
            "host_testing.Headless.observe",
        ] {
            assert!(!generic_intrinsic_allowed(key), "`{key}` was let through");
        }
    }

    #[test]
    fn every_listed_key_is_allowed() {
        for key in GENERIC_INTRINSICS {
            assert!(
                generic_intrinsic_allowed(key),
                "`{key}` is on the list and was refused"
            );
        }
    }

    /// The primitive family is stated once, over `Prim::all()`, so it cannot
    /// be short by a type the way a written-out list of thirteen can.
    #[test]
    fn show_and_to_json_are_allowed_at_every_primitive() {
        for p in Prim::all() {
            let name = p.name();
            assert!(
                generic_intrinsic_allowed(&format!("number.{name}.show")),
                "{name} show"
            );
            assert!(
                generic_intrinsic_allowed(&format!("number.{name}.toJson")),
                "{name} toJson"
            );
        }
    }

    /// And says nothing about anything else in `core/number`. `hash`, `equal` and
    /// `compare` are minted with no generics at all, so they never reach the
    /// check — this pins that widening the family would take an edit.
    #[test]
    fn the_primitive_family_is_those_two_methods_and_no_others() {
        for key in [
            "number.I64.hash",
            "number.I64.equal",
            "number.F64.compare",
            "number.I64.showOff",
        ] {
            assert!(!generic_intrinsic_allowed(key), "`{key}` was let through");
        }
        // A type that is not a primitive, spelled into the same shape.
        assert!(!generic_intrinsic_allowed("number.Decimal.show"));
        // And the prefix alone is not enough.
        assert!(!generic_intrinsic_allowed("number.show"));
        assert!(!generic_intrinsic_allowed("numeric.I64.show"));
    }

    // -----------------------------------------------------------------------
    // Where an instantiation moved `Self`
    // -----------------------------------------------------------------------
    //
    // Which callback parameters the adapter is built for is pure and is tested
    // as such. Whether it *fires*, and what arrives at the handler when it
    // does, are properties of a whole program:
    // `cli/tests/native/conformance.rs`'s
    // `self_through_a_context_is_the_implementing_type` and
    // `cli/tests/native/agreement.rs`'s
    // `a_handler_a_wrapper_rebuilt_is_entered_on_every_backend` are that half —
    // the two shapes that used to exit with no output at all.

    /// A callback parameter spelled `Self` is what the adapter is built for.
    #[test]
    fn a_callback_parameter_spelled_self_is_in_scope() {
        // `Listen.listen`'s handler, and the same shape with generics beside
        // it.
        assert_eq!(
            self_positions(&Ty::func([Ty::SELF, int()], string())),
            vec![0]
        );
        assert_eq!(
            self_positions(&Ty::func([Ty::SELF, int(), p0()], p1())),
            vec![0]
        );
        // Every position, not only the first.
        assert_eq!(
            self_positions(&Ty::func([int(), Ty::SELF, Ty::SELF], Ty::UNIT)),
            vec![1, 2]
        );
    }

    /// Everything else is out of scope, including the method's own generics.
    ///
    /// This is what keeps the adapter off an argument that is genuinely at the
    /// context's type: `Tasks.parallel<C, A, B>`'s step is `fn(C, Int, A) => B`,
    /// an ordinary use of `C` instantiated at the caller's context and meant to
    /// stay there, and something that read the shape of a type rather than the
    /// declaration would hand every step the scheduler instead.
    #[test]
    fn everything_else_is_out_of_scope() {
        assert!(self_positions(&Ty::func([p0(), int()], p1())).is_empty());
        // The receiver itself: argument 0, which the caller skips anyway.
        assert!(self_positions(&Ty::SELF).is_empty());
        // A `Self` the adapter cannot supply one value for.
        assert!(self_positions(&con(3, vec![Ty::SELF])).is_empty());
        assert!(self_positions(&Ty::array(Ty::SELF)).is_empty());
        assert!(self_positions(&Ty::tuple([int(), Ty::SELF])).is_empty());
        // A `Self` in a callback's *result*, which no effect declares.
        assert!(self_positions(&Ty::func([int()], Ty::SELF)).is_empty());
        // And types with no `Self` in them at all.
        assert!(self_positions(&int()).is_empty());
        assert!(self_positions(&Ty::UNIT).is_empty());
        let ctx = Tables::default().add_ctx_type(CtxType::default());
        assert!(self_positions(&Ty::ctx(ctx)).is_empty());
    }

    /// The rejection says something specific enough to act on.
    #[test]
    fn an_unbound_parameter_has_a_note() {
        assert!(!Unbound(0).note().is_empty());
        assert!(!Unbound(0).fix().is_empty());
    }

    // -----------------------------------------------------------------------
    // One function, one symbol
    // -----------------------------------------------------------------------
    //
    // `run` ends by asking `one_symbol_per_function` and reports a `Some` as
    // an internal error, which exits the process — so what is tested here is
    // the question rather than the answer. `language::symbols` asks the same
    // question of every repository in the corpus, end to end.

    /// A function that is only a symbol and a name, which is all either the
    /// check or the report reads.
    fn func(symbol: &str, debug_name: &str, kind: FuncKind) -> Func {
        Func {
            symbol: symbol.to_string(),
            debug_name: debug_name.to_string(),
            params: Vec::new(),
            locals: typed::Locals::new(),
            kind,
            ret: Ty::UNIT,
            desc: None,
            env: false,
            span: Span::NONE,
        }
    }

    /// The shape of the bug this exists about: two bodies, one symbol.
    #[test]
    fn two_defined_functions_on_one_symbol_are_a_clash() {
        let funcs = vec![
            func(
                "__lib_a_buri$ctx$Fixture",
                "//lib/a:Fixture",
                FuncKind::Unbuilt,
            ),
            func("__lib_b_buri$other", "//lib/b:other", FuncKind::Unbuilt),
            func(
                "__lib_a_buri$ctx$Fixture",
                "//lib/b:Fixture",
                FuncKind::Unbuilt,
            ),
        ];
        let clash = one_symbol_per_function(&funcs).expect("the duplicate is not reported");
        assert_eq!(clash.symbol, "__lib_a_buri$ctx$Fixture");
        // Both origins, because a report naming one of the two says nothing
        // about which pair of declarations to go and look at.
        assert_eq!(clash.first, "//lib/a:Fixture");
        assert_eq!(clash.second, "//lib/b:Fixture");
    }

    /// A program whose symbols are all distinct is not reported.
    #[test]
    fn distinct_symbols_are_not_a_clash() {
        let funcs = vec![
            func("__lib_a_buri$map$u1labt", "//lib/a:map", FuncKind::Unbuilt),
            func("__lib_a_buri$map$gyu41g", "//lib/a:map", FuncKind::Unbuilt),
            func("__lib_a_buri$map", "//lib/a:map", FuncKind::Unbuilt),
        ];
        assert!(one_symbol_per_function(&funcs).is_none());
    }

    /// An intrinsic defines nothing, so two of them under one key are two
    /// names for one runtime entry. `Str.compare`, reached both inherently and
    /// through `Ordered`, is the live example — and the exclusion has to be the
    /// one `language::symbols` makes, or a green corpus and a passing compiler
    /// would be saying different things.
    #[test]
    fn two_intrinsics_on_one_key_are_not_a_clash() {
        let intrinsic = || FuncKind::Intrinsic("str.compare".to_string());
        let funcs = vec![
            func("str_compare", "core/str:Str.compare", intrinsic()),
            func("str_compare", "core/cmp:Ord.compare", intrinsic()),
        ];
        assert!(one_symbol_per_function(&funcs).is_none());
        // But an intrinsic that shares a symbol with bodies is still two
        // bodies under one name, and the bodies are the two.
        let funcs = vec![
            func("str_compare", "core/str:Str.compare", intrinsic()),
            func("str_compare", "//lib/a:compare", FuncKind::Unbuilt),
            func("str_compare", "//lib/b:compare", FuncKind::Unbuilt),
        ];
        let clash = one_symbol_per_function(&funcs).expect("the two bodies are not reported");
        assert_eq!(clash.first, "//lib/a:compare");
        assert_eq!(clash.second, "//lib/b:compare");
    }

    // -----------------------------------------------------------------------
    // The instantiation tag
    // -----------------------------------------------------------------------

    /// Six digits of the alphabet the doc names, and the wide tag extends the
    /// short one rather than replacing it — which is what keeps a widened
    /// symbol from ever equalling another instantiation's short one.
    #[test]
    fn a_tag_is_base_36_and_the_wide_one_extends_it() {
        let targs = "[Con(TyConId(1), [])]";
        let short = base36_hash(targs, TAG_DIGITS);
        let wide = base36_hash(targs, WIDE_DIGITS);
        assert_eq!(short.len(), 6);
        assert_eq!(wide.len(), 12);
        assert!(
            wide.starts_with(&short),
            "`{wide}` does not extend `{short}`"
        );
        assert!(
            short
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
            "`{short}` is not base 36"
        );
        assert_eq!(short_hash(targs), short);
    }

    /// Two instantiations of one function whose type arguments land on one
    /// six-digit tag get two symbols.
    ///
    /// The pair is real rather than contrived: `TyConId(188648)` and
    /// `TyConId(325966)` are the first two renderings of that shape the tag
    /// cannot tell apart, which is what a program with tens of thousands of
    /// instantiations of a single generic would eventually hand this.
    #[test]
    fn two_instantiations_on_one_tag_are_told_apart() {
        let a = "[Con(TyConId(188648), [])]";
        let b = "[Con(TyConId(325966), [])]";
        assert_eq!(base36_hash(a, TAG_DIGITS), base36_hash(b, TAG_DIGITS));

        let mut taken = HashMap::default();
        let first = instantiation_symbol(&mut taken, "__lib_a_buri$map", a);
        let second = instantiation_symbol(&mut taken, "__lib_a_buri$map", b);
        assert_ne!(first, second);
        // The one that got there first keeps the symbol it would have had, so
        // a collision costs the caches and goldens of one instantiation rather
        // than of every generic in the program.
        assert_eq!(first, "__lib_a_buri$map$gyu41g");
        assert_eq!(second, "__lib_a_buri$map$gyu41gkxaqh5");

        let funcs = vec![
            func(&first, "//lib/a:map", FuncKind::Unbuilt),
            func(&second, "//lib/a:map", FuncKind::Unbuilt),
        ];
        assert!(one_symbol_per_function(&funcs).is_none());
    }

    /// Asking twice for one instantiation is one symbol, not a collision with
    /// itself — `request` answers a repeat out of `index` and never reaches
    /// here, and if it ever does, the answer is the same symbol.
    #[test]
    fn one_instantiation_asked_twice_keeps_its_tag() {
        let targs = "[Con(TyConId(1), [])]";
        let mut taken = HashMap::default();
        let first = instantiation_symbol(&mut taken, "__lib_a_buri$map", targs);
        let again = instantiation_symbol(&mut taken, "__lib_a_buri$map", targs);
        assert_eq!(first, again);
        assert_eq!(taken.len(), 1);
    }

    /// Two *different functions* mangled alike are not disambiguated here.
    ///
    /// It is the context-constructor bug in generic clothing: the tag is the
    /// same because the type arguments are the same, and the base is the same
    /// because something upstream forgot to qualify one of them. Widening
    /// would hide it under a longer name; leaving it is what lets the check at
    /// the end of `run` say which two declarations are at fault.
    #[test]
    fn two_functions_mangled_alike_are_left_for_the_check() {
        let targs = "[Con(TyConId(1), [])]";
        let mut taken = HashMap::default();
        let one = instantiation_symbol(&mut taken, "__lib_buri$map", targs);
        let two = instantiation_symbol(&mut taken, "__lib_buri$map", targs);
        assert_eq!(one, two);
        let funcs = vec![
            func(&one, "//lib/a:map", FuncKind::Unbuilt),
            func(&two, "//lib/b:map", FuncKind::Unbuilt),
        ];
        let clash = one_symbol_per_function(&funcs).expect("the naming bug is not reported");
        assert_eq!(clash.first, "//lib/a:map");
        assert_eq!(clash.second, "//lib/b:map");
    }
}
