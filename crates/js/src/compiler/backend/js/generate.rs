//! The JavaScript emitter.
//!
//! Turns the middle end's tree into a JavaScript AST. Evaluation order is
//! fully specified (SPEC 8.2), and this is where that matters most: an
//! expression that needs statements to compute is hoisted into the enclosing
//! statement list rather than wrapped in a closure, except where hoisting
//! would move work across a branch that might not be taken.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "every operation here counts positions in a tree already held in \
              memory — a slot within an aggregate, an argument within a call, \
              the next temporary's number — so no operand exceeds that tree's \
              size and every result is one step past a position that exists. \
              The one subtraction, narrowing a folded literal to its type's \
              width, runs only after the width has been bounded"
)]

use crate::compiler::backend::js::crossing::HOSTED_PROGRAM;
use crate::compiler::backend::js::javascript::{
    self, BinOp, Expr, RuntimeDecl, Stmt, UnOp, VarKind, F64,
};
use crate::compiler::backend::js::park::{self, Call, In, Parking};
use crate::compiler::backend::Profile;
use crate::compiler::middle::monomorphize::{self, Desc, FuncKind, Program, ProgramRoots};
use crate::compiler::middle::rc;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::typed::{self, ExprKind, PatKind, PrimOp, UnaryOp};
use crate::compiler::semantics::types::{
    field_types, FieldId, FuncIdx, LocalId, Prim, Tables, Ty, TyConId, TyDef, VariantId,
};
use crate::hash::{Map as HashMap, Set as HashSet};
use std::sync::OnceLock;

pub struct Output {
    pub stmts: Vec<Stmt>,
    /// Names the minifier must not rename.
    pub roots: Vec<String>,
    pub missing_intrinsics: Vec<String>,
    /// The function values the page asks for an answer at once but which
    /// wait ([`Parking::waits`]). Empty in every chunk.
    pub waits: Vec<crate::diagnostics::Span>,
    /// The chunks `core/lazy` split out, in the order `middle::chunks`
    /// numbered them. Empty for nearly every program.
    pub chunks: Vec<Output>,
    /// Where each function's checks were written, by the function's name
    /// ([`javascript::Places`]). Empty in every chunk, which shares the
    /// artifact's.
    pub places: HashMap<String, Vec<crate::diagnostics::Span>>,
}

/// The state that belongs to the *one function* being emitted.
///
/// These were three fields on `Gen` beside the whole-program ones, cleared by
/// three hand-written lines at each of the two places a new function starts —
/// and `merged_group` cleared two of the three. Entering a function now
/// replaces the whole value, so there is no partially-reset state: a leftover
/// `names` map would emit another function's variable names.
struct FnState<'a> {
    /// The current function's locals.
    locals: &'a typed::Locals,
    /// Their names, indexed by `LocalId`, each spelled the first time it is
    /// asked for: many locals are never named in the emitted text.
    names: Dense<LocalId, std::sync::OnceLock<String>>,
    temp: usize,
    /// What a `Continue` in this function's body rebinds.
    loops: LoopSlots,
    /// Where this body's sharing marks go. See [`Marks`].
    marks: Marks,
    /// Where each of this body's checks was written: the `k`th passes
    /// `$at{k}`.
    places: Vec<crate::diagnostics::Span>,
}

/// Where one function body's sharing marks go, keyed by the **address** of the
/// node they belong to.
///
/// `middle::rc` numbers a body's nodes in pre-order and keys its plan by that
/// number; this emitter walks the same tree by reference and restructures it
/// as it goes, so a second copy of the numbering here would be a second copy
/// of a rule that has to agree exactly. One pre-order pass records where each
/// number's node *is*, and every lookup after that is the node the emitter is
/// already holding. The tree does not move while a function is emitted, so the
/// address is a name for the node and nothing else.
#[derive(Default)]
struct Marks {
    /// Mark the value this node produces: `None` unconditionally, `Some(l)`
    /// only if `l` — the parent this projection reads out of — is itself
    /// marked.
    value: HashMap<usize, Option<LocalId>>,
    /// Locals to mark before this node's own code runs.
    locals: HashMap<usize, Vec<LocalId>>,
    /// Nodes whose `locals` have already been emitted, so that a node reached
    /// through `tail` and then again through `expr` marks once.
    done: HashSet<usize>,
    /// The names arms bind that take the scrutinee's mark
    /// ([`rc::FuncPlan::inherited`]).
    inherited: HashSet<LocalId>,
}

/// A node's address, which is what [`Marks`] is keyed by.
fn node_key(e: &typed::Expr) -> usize {
    std::ptr::from_ref(e) as usize
}

impl<'a> FnState<'a> {
    /// The state for a function whose locals are named positionally.
    fn for_locals(locals: &'a typed::Locals) -> FnState<'a> {
        FnState {
            locals,
            names: locals.map(|_| std::sync::OnceLock::new()),
            temp: 0,
            loops: LoopSlots::default(),
            marks: Marks::default(),
            places: Vec::new(),
        }
    }
}

/// The parameters a `Continue` assigns, and the name of the dispatch
/// parameter a multi-entry loop selects its entry with.
///
/// `middle::tail_calls` decided that this function loops and what its loop
/// rebinds; all that is left here is the two names, and the dispatch parameter
/// is the one thing the tree deliberately does not carry — an entry is a
/// control index rather than a value of any Buri type, so the backend spells
/// it (`typed::ExprKind::Continue`).
#[derive(Default)]
struct LoopSlots {
    targets: Vec<String>,
    which: Option<String>,
}

pub struct Gen<'a> {
    pub(crate) program: &'a Program,
    pub(crate) tables: &'a Tables,
    /// State for the function currently being emitted.
    func: FnState<'a>,
    pub(crate) missing: Vec<String>,
    defensive_aborts: bool,
    /// Declarations a helper needed to emit alongside what it returned.
    extra: Vec<Stmt>,
    /// Constant aggregates, shared rather than rebuilt. See `Gen::intern`.
    consts: Vec<Expr>,
    /// Printed form of each interned aggregate, so an identical one anywhere
    /// in the program reaches the same declaration.
    const_index: HashMap<String, usize>,
    /// Set while emitting a `context { .. }`, where nothing may be shared.
    in_context: bool,
    /// Where a second reference to a value comes into existence, from
    /// `middle::rc` run with `Options::sharing`. Empty for a `Gen` that is only
    /// being asked which intrinsics exist.
    sharing: &'a rc::Plan,
    /// Which functions and function values can park: the `async` column.
    /// `None` for a `Gen` that is only being asked which intrinsics exist.
    parking: Option<&'a Parking>,
    /// The `Program::funcs` slot whose body is being emitted, because
    /// [`Parking::value_parks`] reads a local and a local means nothing
    /// without one. `None` until [`Gen::function`] starts one.
    slot: Option<FuncIdx>,
    /// Whether the body being emitted is the slot's plain twin: the one a
    /// call enters when none of its function-typed arguments park.
    sync: bool,
    /// Where each adopted function's checks were written, by its name.
    places: HashMap<String, Vec<crate::diagnostics::Span>>,
    /// Which descriptors can hold a value of their own type. See
    /// [`Gen::recursive`].
    recursive: std::sync::Mutex<HashMap<usize, bool>>,
    /// What [`Gen::inline_intrinsic`] learned of each callee, awaited or not,
    /// with each argument count. See [`Expansion`].
    expansions: HashMap<(FuncIdx, bool, usize), Option<Expansion>>,
}

/// Where the expansion of a call to an intrinsic reads each of its arguments:
/// for argument `i`, each position among the names the expansion reads, and
/// whether that read is conditional. Learned once per callee from an expansion
/// against placeholders, which is a function of the callee, whether it is
/// awaited and the argument count alone.
type Expansion = Box<[Vec<(usize, bool)>]>;

/// The runtime's exports, so a missing one is a build error rather than a
/// `ReferenceError` at run time. Sorted, by `build.rs`.
fn runtime_names() -> &'static [&'static str] {
    include!(concat!(env!("OUT_DIR"), "/runtime_names.rs"))
}

/// The runtime's top-level declarations, as written or stripped, each cut out
/// by `build.rs`.
fn runtime_declarations(pretty: bool) -> &'static [RuntimeDecl] {
    // `(name, written start, written end, stripped start, stripped end)`.
    const DECLS: &[(&str, usize, usize, usize, usize)] =
        include!(concat!(env!("OUT_DIR"), "/runtime_decls.rs"));
    const STRIPPED: &str = include_str!(concat!(env!("OUT_DIR"), "/runtime.stripped.js"));
    static WRITTEN: OnceLock<Vec<RuntimeDecl>> = OnceLock::new();
    static SHORT: OnceLock<Vec<RuntimeDecl>> = OnceLock::new();
    let (text, which) = if pretty {
        (crate::compiler::backend::js::runtime_source(), &WRITTEN)
    } else {
        (STRIPPED, &SHORT)
    };
    which.get_or_init(|| {
        DECLS
            .iter()
            .map(|&(name, a, b, c, d)| {
                let at = if pretty { a..b } else { c..d };
                RuntimeDecl::new(name, text.get(at).unwrap_or_default())
            })
            .collect()
    })
}

impl<'a> Gen<'a> {
    /// A generator over one program.
    ///
    /// Split out of `generate` so that the intrinsic probe can have one without
    /// emitting anything — asking "does this backend implement this key" has to
    /// go through the same `Gen::intrinsic` the emission does, or the answer is
    /// a second implementation of the question and the two drift.
    fn over(
        program: &'a Program,
        tables: &'a Tables,
        profile: Profile,
        sharing: &'a rc::Plan,
    ) -> Gen<'a> {
        Gen {
            program,
            tables,
            func: FnState {
                locals: const { &Dense::new() },
                names: Dense::new(),
                temp: 0,
                loops: LoopSlots::default(),
                marks: Marks::default(),
                places: Vec::new(),
            },
            missing: Vec::new(),
            defensive_aborts: profile.defensive_aborts(),
            extra: Vec::new(),
            consts: Vec::new(),
            const_index: HashMap::default(),
            in_context: false,
            sharing,
            parking: None,
            slot: None,
            sync: false,
            places: HashMap::default(),
            recursive: std::sync::Mutex::default(),
            expansions: HashMap::default(),
        }
    }

    /// Whether the function in slot `index` is one this backend prints
    /// `async`, and so whether a call to it has to be awaited.
    ///
    /// "Is this printed `async`" and "is this call awaited" are the same
    /// question asked at the two ends of one call, so both read this — and
    /// both read [`park::parkability`]'s column rather than a set of this
    /// backend's own. Until B2 landed they could not: the column answered
    /// `true` at every indirect call, and printing `async` on a function
    /// because one of its arms calls a function value is what hands JavaScript
    /// a promise where it expects a value. [`Parking`] is where that
    /// argument now lives, in full.
    ///
    /// A `Gen` with no column answers `false`, which is what one that is
    /// only being asked which intrinsics exist wants: nothing is emitted, so
    /// nothing is awaited.
    pub(crate) fn parks(&self, index: FuncIdx) -> bool {
        self.parking.as_ref().is_some_and(|p| p.parks(index))
    }

    /// Whether a call *through* this function value has to be awaited.
    ///
    /// The same question as [`Gen::parks`] asked where there is no name to ask
    /// it under, and the reason [`Parking`] tracks function values at all.
    fn value_parks(&self, callee: &typed::Expr) -> bool {
        self.parking
            .zip(self.here())
            .is_some_and(|(p, at)| p.value_parks(at, callee))
    }

    /// The body being emitted, as [`Parking`] names it.
    fn here(&self) -> Option<In> {
        self.slot.map(|slot| In {
            slot,
            sync: self.sync,
        })
    }

    /// What a call to `callee` with these arguments does here: whether it is
    /// awaited, and whether it names the callee's plain twin.
    fn call_of(&self, callee: FuncIdx, args: &[typed::Expr]) -> Call {
        match self.parking.zip(self.here()) {
            Some((p, at)) => p.call(at, callee, args),
            None => Call {
                parks: false,
                twin: false,
            },
        }
    }

    /// The name a call reaches `callee` by: its own symbol, or its plain
    /// twin's.
    fn callee_symbol(&self, callee: FuncIdx, call: Call) -> String {
        let sym = self.symbol(callee);
        if call.twin {
            twin_symbol(&sym)
        } else {
            sym
        }
    }

    /// The marks for one body, from the plan's node numbers and one pre-order
    /// pass over the tree.
    ///
    /// Only the increments are read. A release is what a garbage collector
    /// does, and this backend emits none — the plan's `DecRef` sites and its
    /// ownership column are all for the native branch.
    /// The marks for one body: the plan's node numbers, resolved to nodes by
    /// one pre-order pass.
    ///
    /// **Which types carry a mark is not decided here.** `rc::sharing` runs its
    /// classifier over the whole program and emits a site only where a value
    /// can reach a list; a second opinion in the backend would be a second
    /// rule to keep in step, and the direction it could get wrong is an
    /// aliased list nobody copied.
    fn marks_for(&self, f: &monomorphize::Func, plan: &rc::FuncPlan) -> Marks {
        let mut marks = Marks {
            inherited: plan.inherited.iter().copied().collect(),
            ..Marks::default()
        };
        let Some(body) = f.body() else { return marks };
        let mut increments: HashMap<rc::NodeId, Vec<&rc::Site>> = HashMap::default();
        for site in plan.sites.iter().filter(|s| s.op == rc::RcOp::IncRef) {
            increments.entry(site.node).or_default().push(site);
        }
        // Most bodies have no increment, and walking one finds nothing.
        if increments.is_empty() {
            return marks;
        }
        crate::profile::work(crate::profile::Work::JsBodiesWalkedForMarks, 1);
        rc::preorder(body, &mut |node, e| {
            let Some(sites) = increments.get(&node) else {
                return;
            };
            let key = node_key(e);
            for site in sites {
                match site.target {
                    // A projection: the value this node produces is a second
                    // reference to something a parent still holds.
                    rc::Target::Node(_) => {
                        let parent = plan
                            .inherits
                            .iter()
                            .find(|(n, _)| *n == node)
                            .map(|(_, l)| *l);
                        marks.value.insert(key, parent);
                    }
                    // A local read that keeps the local alive past it — and,
                    // where the node is not the read itself, a lambda's
                    // capture or an arm's payload, which are marked as
                    // statements before it.
                    rc::Target::Local(_) if matches!(e.kind, ExprKind::Local(_)) => {
                        marks.value.entry(key).or_insert(None);
                    }
                    rc::Target::Local(l) => marks.locals.entry(key).or_default().push(l),
                    // A release, never an increment.
                    rc::Target::LocalExcept(..) => {}
                }
            }
        });
        marks
    }
}

/// The intrinsic keys this backend has no body for, asked of the program
/// rather than accumulated as a side effect of a failed emission.
///
/// `Gen::intrinsic` is the one place that knows, so this calls it — with the
/// arguments the emitter would have passed, because several intrinsics decide
/// on arity. Nothing it builds is kept.
pub fn unimplemented_intrinsics(program: &Program, tables: &Tables) -> Vec<String> {
    let no_sharing = rc::Plan::default();
    let mut g = Gen::over(program, tables, Profile::Debug, &no_sharing);
    let mut out = Vec::new();
    for f in program.funcs.iter() {
        let FuncKind::Intrinsic(key) = &f.kind else {
            continue;
        };
        g.func = FnState::for_locals(&f.locals);
        let mut args: Vec<Expr> = f
            .params
            .iter()
            .map(|p| Expr::ident(g.local_name_of(p)))
            .collect();
        if g.intrinsic(false, key, &mut args, f).is_none() {
            out.push(key.clone());
        }
    }
    out
}

pub fn generate(program: &Program, tables: &Tables, profile: Profile) -> Output {
    generate_with(program, tables, profile, profile.pretty())
}

/// [`generate`], letting the caller select the pre-stripped runtime even on a
/// debug profile (used by `Js::emit_unminified` for fast test bundles).
pub fn generate_with(
    program: &Program,
    tables: &Tables,
    profile: Profile,
    pretty_runtime: bool,
) -> Output {
    let (sharing, mut parking) = analyses(program, tables);
    let waits = std::mem::take(&mut parking.waits);
    let mut g = Gen::over(program, tables, profile, &sharing);
    g.parking = Some(&parking);

    let mut stmts = Vec::new();
    // A program that reaches a node module by name needs `require`, which an
    // ES module does not have. Emitted only when it is needed, so a browser
    // artifact never names `node:module` — and *guarded*, because a program
    // may reach `Stdout.writeBytes`, which every platform grants including
    // `WEB`, where there is no such module to resolve. A static `import` is
    // resolved before a line of the artifact runs and would fail the whole
    // page; a dynamic one behind `typeof process` is never reached there, and
    // `$fs`/`$fsp` answer the absence with a refusal that names it.
    //
    // The `await` is module top level, where it is available because every
    // artifact this backend writes is an ES module.
    if needs_require(program) {
        stmts.push(Stmt::Raw(
            "const $require=typeof process===\"undefined\"?undefined:\
             (await import(\"node:module\")).createRequire(import.meta.url);"
                .to_string(),
        ));
    }
    // The runtime, one declaration at a time so that dead code elimination can
    // drop what a program does not reach. It is hand-written JavaScript, so it
    // is compacted by the tokenizer in `javascript::strip` rather than by the AST
    // printer.
    for decl in runtime_declarations(pretty_runtime) {
        stmts.push(Stmt::RawDecl(decl));
    }
    // Where the shared constants go, once the bodies below have said which
    // ones they need.
    let runtime_end = stmts.len();

    // The stylesheet, as one string the compiler wrote. `mount` puts it in the
    // document; `platform/effect/testing` reads it back. It is an assignment rather than a
    // declaration so that the runtime owns the binding — and a statement that
    // is not a declaration is a dead-code root, which is what keeps the
    // binding alive for the two readers above.
    //
    // Emitted only when there is a sheet, so a program that styles nothing
    // carries no trace of the styling machinery at all.
    if !program.stylesheet.is_empty() {
        let sheet = if profile == Profile::Release {
            minify_css(&program.stylesheet)
        } else {
            program.stylesheet.clone()
        };
        stmts.push(Stmt::Expr(Expr::Assign {
            target: Box::new(Expr::ident("$ui_sheet")),
            value: Box::new(Expr::Str(sheet)),
        }));
    }

    // The two halves of the user-interface runtime that nothing in the program
    // *names*, filled in here or left out entirely.
    //
    // Both are reached through a hole in `runtime.js` rather than by name, and
    // the assignment below is the only thing that ever fills one. A statement
    // that is not a declaration is a dead-code root, so the assignment is what
    // keeps the machinery alive — and its absence is what lets `eliminate_dead`
    // take the machinery out. The alternative is what was there before: a call
    // by name, which dead-code elimination cannot argue with, so a program
    // whose styles are all static shipped the 3.5 KB inline lowering and one
    // with no design tokens shipped the 1.7 KB of theme resolution.
    //
    // Asked of the program rather than of the platform: a `JS` test binary
    // rendering a headless tree is as much a user interface as a `WEB` output,
    // and a `WEB` output with no computed style is as free of the tier as any
    // other program.
    for (flag, hole, filling) in [
        (program.inline_styles, "$tree_declare_hook", "$tree_declare"),
        (program.themes, "$ui_theme_hook", "$ui_theme_install"),
        (program.icons, "$tree_icon_hook", "$tree_icon"),
        (program.tooltips, "$tree_tooltip_hook", "$tree_tooltip"),
        (program.drawings, "$tree_drawing_hook", "$tree_drawing"),
    ] {
        if flag {
            // An `Animation` in the inline tier needs the lowering that knows
            // one, which `$tree_motion` builds around the plain one. Only a
            // program that can put one there pays for it.
            let value = if hole == "$tree_declare_hook" && program.inline_animations {
                Expr::call(Expr::ident("$tree_motion"), Vec::new())
            } else {
                Expr::ident(filling)
            };
            stmts.push(Stmt::Expr(Expr::Assign {
                target: Box::new(Expr::ident(hole)),
                value: Box::new(value),
            }));
        }
    }

    // Type descriptors, for the structural operations `derive` stands for.
    // Descriptors that only reference earlier descriptors are initialized
    // directly (`const $Di = [...]`); self-recursive or forward-referencing
    // descriptors are declared empty first and filled afterwards via `.push()`.
    let desc_start = stmts.len();
    let desc_items: Vec<Vec<Expr>> = program
        .descriptors
        .iter()
        .map(|d| g.descriptor(d))
        .collect();
    let mut deferred_descs: Vec<(usize, Vec<Expr>)> = Vec::new();
    for (i, items) in desc_items.into_iter().enumerate() {
        let needs_push = items.iter().any(|e| expr_refs_desc_ge(e, i));
        if needs_push {
            stmts.push(Stmt::Var {
                kind: VarKind::Const,
                name: descriptor_name(i),
                init: Some(Expr::Array(Vec::new())),
            });
            deferred_descs.push((i, items));
        } else {
            stmts.push(Stmt::Var {
                kind: VarKind::Const,
                name: descriptor_name(i),
                init: Some(Expr::Array(items)),
            });
        }
    }
    for (i, items) in deferred_descs {
        stmts.push(Stmt::Expr(Expr::call(
            Expr::member(Expr::ident(descriptor_name(i)), "push"),
            items,
        )));
    }
    let desc_end = stmts.len();

    // One equality per type, in place of the runtime walker.
    //
    // `$eq` is generic: it asks `typeof`/`Array.isArray` of every element it
    // reaches, and because every type in the program shares that one call site
    // it is the only megamorphic code in an artifact. Compiled at the type,
    // a two-field struct is `a[0]===b[0]&&a[1]===b[1]` — no dispatch left at
    // all. `eliminate_dead` drops the ones nothing reaches.
    for i in 0..program.descriptors.len() {
        if let Some(decl) = g.eq_decl(i) {
            stmts.push(decl);
        }
    }

    // Each function on a worker, with a generator of its own; see
    // [`Gen::function`] for what it hands back and [`Gen::adopt`] for how the
    // constants it shared join the program's.
    //
    // A slot whose two bodies differ is emitted twice: its `async` body, and
    // the plain twin a call none of whose function-typed arguments park
    // enters instead ([`Parking::twin`]).
    let defined = defined_functions(program, &sharing, &parking);
    let emitted: Vec<Emitted> = if javascript::worth_workers(defined.len()) {
        crate::parallel::map_items_with(
            &defined,
            || g.worker(),
            |w, _, &(fi, f, plan, sync)| w.function(fi, f, plan, sync),
        )
    } else {
        let mut w = g.worker();
        defined
            .iter()
            .map(|&(fi, f, plan, sync)| w.function(fi, f, plan, sync))
            .collect()
    };
    for e in emitted {
        stmts.push(g.adopt(e));
    }

    // Tier 1 `$k*` inlining: any shared constant whose sole reference is inside
    // another top-level `$k*` or `$D*` initializer is inlined directly into
    // that initializer. Because both run once at module load, this eliminates
    // the `const $kN=` binding with zero extra runtime allocations.
    let n_consts = g.consts.len();
    let mut in_consts = vec![0u32; n_consts];
    let mut in_descs = vec![0u32; n_consts];
    let mut in_other = vec![0u32; n_consts];
    for e in &g.consts {
        count_const_refs_expr(e, &mut in_consts);
    }
    for s in stmts.get(desc_start..desc_end).unwrap_or_default() {
        count_const_refs_stmt(s, &mut in_descs);
    }
    for s in stmts.get(desc_end..).unwrap_or_default() {
        count_const_refs_stmt(s, &mut in_other);
    }
    let mut inlined = vec![false; n_consts];
    for i in 0..n_consts {
        let other = in_other.get(i).copied().unwrap_or(0);
        let c_cnt = in_consts.get(i).copied().unwrap_or(0);
        let d_cnt = in_descs.get(i).copied().unwrap_or(0);
        if other == 0 && c_cnt.saturating_add(d_cnt) == 1 {
            let name = const_name(i);
            let Some(val) = g.consts.get(i).cloned() else {
                continue;
            };
            if c_cnt == 1 {
                for later in g.consts.get_mut(i.saturating_add(1)..).unwrap_or_default() {
                    if replace_const_ref_expr(later, &name, &val) {
                        break;
                    }
                }
            } else {
                for s in stmts.get_mut(desc_start..desc_end).unwrap_or_default() {
                    if replace_const_ref_stmt(s, &name, &val) {
                        break;
                    }
                }
            }
            if let Some(slot) = inlined.get_mut(i) {
                *slot = true;
            }
        }
    }

    // The shared constants the bodies above reached for, spliced in ahead of
    // them. Function declarations hoist, so their order relative to these does
    // not matter; the entry epilogue is a statement and does run, which is why
    // they are inserted rather than appended.
    let consts: Vec<Stmt> = g
        .consts
        .iter()
        .enumerate()
        .filter(|(i, _)| !inlined.get(*i).copied().unwrap_or(false))
        .map(|(i, e)| Stmt::Var {
            kind: VarKind::Const,
            name: const_name(i),
            init: Some(e.clone()),
        })
        .collect();
    stmts.splice(runtime_end..runtime_end, consts);

    let mut roots = Vec::new();
    // **What an entry *is* is decided by its platform.** An entry with a `js`
    // file is called by that file; everything else runs itself and reports how
    // it went. The two epilogues are the whole of that difference in the
    // artifact.
    if !program.hosted.exports.is_empty() {
        // A repository platform's entry with a `js` file: the file calls its
        // handler(s), so the artifact hands them over rather than starting itself.
        let mut entries = Vec::with_capacity(program.hosted.exports.len());
        for export in &program.hosted.exports {
            let f = program.funcs.get(export.func);
            roots.push(f.symbol.clone());
            entries.push((export.name.as_str(), f.symbol.as_str(), f));
        }
        stmts.push(g.hosted_exports(&entries));
        roots.push(String::from(HOSTED_PROGRAM));
        if program.hosted.ui {
            stmts.push(Stmt::Raw(String::from(
                super::crossing::HOSTED_UI_DEFINITION,
            )));
            roots.push(String::from(super::crossing::HOSTED_UI));
        }
    }
    if let ProgramRoots::Main(root) = &program.roots {
        let entry = root.func();
        // `.Ok(())` exits 0. `.Err(msg)` prints `msg` to stderr and exits 1.
        let sym = program.funcs.get(entry).symbol.clone();
        roots.push(sym.clone());
        // A promise only when the entry itself parks, so an artifact whose
        // `main` never waits is the same bytes it was before this transform.
        // Awaited at module top level only where something imports the
        // artifact and may wait for `main` (a page, a probe, a browser, where
        // `import.meta.main` is not `true`). Run as the program itself, nothing
        // is, and a pending top-level `await` would hide the idle event loop
        // that the actor waits watch for (`runtime.js`'s `$actorQuiet`).
        // What the two arms *do* is `runtime.js`'s `$done` and `$failed`,
        // because both have to flush what the program printed before they say
        // anything of their own — and a flush before a `process.exit` is a
        // claim only the runtime's synchronous writer can keep
        // (buri-lang/buri#42).
        stmts.push(Stmt::Raw(if g.parks(entry) {
            format!(
                "const $m={sym}().then($done).catch($failed);if(import.meta.main!==true)await $m;"
            )
        } else {
            format!("try{{const r={sym}();$done(r)}}catch(e){{$failed(e)}}")
        }));
    }

    if !program.roots.tests().is_empty() {
        let harness = g.test_harness();
        stmts.append(&mut g.extra);
        stmts.push(harness);
        // The runner appends its own epilogue after minification, so what that
        // epilogue names has to survive dead code elimination.
        for name in ["$run", "$write", "$str", "$t", "$host"] {
            roots.push(name.into());
        }
    }

    let (stmts, roots, chunks) = split_chunks(program, stmts, roots);
    Output {
        stmts,
        roots,
        missing_intrinsics: g.missing,
        waits,
        chunks,
        places: g.places,
    }
}

/// The slots of the functions the artifact declares: every one, except a
/// dropped function and an intrinsic whose symbol an earlier intrinsic already
/// took.
///
/// Two intrinsics may share a symbol (`middle::monomorphize`'s
/// `one_symbol_per_function` says why): they are two names for one runtime
/// entry. `Str`'s `compare` is one, reached directly and through `Ordered`.
/// Each would print as a function of that name, and a module that declares one
/// name twice is a `SyntaxError` under node. One declaration answers both.
fn defined_functions<'p>(
    program: &'p Program,
    sharing: &'p rc::Plan,
    parking: &Parking,
) -> Vec<(FuncIdx, &'p monomorphize::Func, &'p rc::FuncPlan, bool)> {
    // An intrinsic is declared once per symbol, so its plain twin is wanted
    // when any slot under that symbol has one.
    let twins: HashSet<&str> = program
        .funcs
        .entries()
        .filter(|(fi, _)| parking.twin(*fi))
        .map(|(_, f)| f.symbol.as_str())
        .collect();
    let mut intrinsics: HashSet<&str> = HashSet::default();
    let mut out = Vec::with_capacity(program.funcs.len());
    // `rc::analyze` plans each function in `program.funcs` order.
    for ((fi, f), plan) in program.funcs.entries().zip(&sharing.funcs) {
        match f.kind {
            FuncKind::Dropped => continue,
            FuncKind::Intrinsic(_) if !intrinsics.insert(&f.symbol) => continue,
            _ => {}
        }
        out.push((fi, f, plan, false));
        if !twins.is_empty() && twins.contains(f.symbol.as_str()) {
            out.push((fi, f, plan, true));
        }
    }
    crate::profile::work(crate::profile::Work::JsFunctionsDeclared, out.len());
    out
}

/// The name of a slot's plain twin: the body a call enters when none of its
/// function-typed arguments park.
pub(crate) fn twin_symbol(symbol: &str) -> String {
    format!("{symbol}{TWIN}")
}

/// What [`twin_symbol`] appends.
const TWIN: &str = "$sync";

/// The ownership half of `middle::rc`, which this branch of the pipeline runs
/// for its increments alone, and the `async` column.
///
/// Neither reads the other, so the column is worked out on a thread of its own
/// beside the plan.
fn analyses(program: &Program, tables: &Tables) -> (rc::Plan, Parking) {
    // A program with no `ui/node` writes no user interface for a row to wait
    // in.
    let tree = program.shapes.node.map(|node| tables.tycon(node).module);
    let parkability = || {
        park::parkability(program, tables, |con| {
            tree.is_some_and(|tree| tables.tycon(con).module == tree)
        })
    };
    if !javascript::worth_workers(program.funcs.len()) {
        return (rc::sharing(program), parkability());
    }
    std::thread::scope(|scope| {
        let parking = std::thread::Builder::new()
            .name("buri-worker".into())
            .stack_size(crate::parallel::STACK)
            .spawn_scoped(scope, parkability);
        let sharing = rc::sharing(program);
        // No thread to be had, or one that did not finish, is the column
        // worked out here instead.
        let parking = parking
            .ok()
            .and_then(|worker| worker.join().ok())
            .unwrap_or_else(parkability);
        (sharing, parking)
    })
}

/// One function as a worker emitted it.
///
/// Its shared constants are numbered from zero, in the order it first reached
/// for each, because the worker started the function with an empty table. The
/// program's table numbers them in that same order, function after function —
/// which is what [`Gen::adopt`] does on the way in, so the names come out as
/// they would have from one generator walking the functions in order.
struct Emitted {
    decl: Stmt,
    consts: Vec<Expr>,
    missing: Vec<String>,
    places: Vec<crate::diagnostics::Span>,
}

impl<'a> Gen<'a> {
    /// A generator for a worker: the program's analyses, and tables of its
    /// own.
    fn worker(&self) -> Gen<'a> {
        Gen {
            defensive_aborts: self.defensive_aborts,
            parking: self.parking,
            ..Gen::over(self.program, self.tables, Profile::Debug, self.sharing)
        }
    }

    /// Emits `f`, the function in slot `fi`, whose sharing plan is `plan`:
    /// its plain twin when `sync` is set, and its own body otherwise.
    fn function(
        &mut self,
        fi: FuncIdx,
        f: &'a monomorphize::Func,
        plan: &rc::FuncPlan,
        sync: bool,
    ) -> Emitted {
        self.consts.clear();
        self.const_index.clear();
        self.func = FnState::for_locals(&f.locals);
        self.slot = Some(fi);
        self.sync = sync;
        // `async` iff this instantiation waits. A suspending intrinsic's own
        // wrapper is included: no `await` lands in it, but it returns what
        // the host hands back, and an `async` function returns that through
        // the promise its caller is already awaiting.
        let is_async = self
            .parking
            .is_some_and(|p| p.body_is_async(In { slot: fi, sync }));
        self.func.marks = self.marks_for(f, plan);
        let mut params: Vec<String> = f.params.iter().map(|p| self.local_name_of(p)).collect();

        // A body the middle end turned into a loop takes one more parameter
        // than the tree says: the entry a caller enters at. Nothing else about
        // emitting it is special, which is the point of the rewrite.
        if let Some(entries) = loop_entries(f) {
            self.func.loops.targets = params.clone();
            if entries > 1 {
                self.func.loops.which = Some(DISPATCH.to_string());
                params.insert(0, DISPATCH.to_string());
            }
        }

        let body = match &f.kind {
            FuncKind::Body(e) => {
                let mut out = Vec::new();
                self.tail(e, &mut out);
                out
            }
            FuncKind::Intrinsic(key) => {
                let mut args: Vec<Expr> = params.iter().map(|p| Expr::ident(p.clone())).collect();
                match self.intrinsic(is_async, key, &mut args, f) {
                    Some(e) => vec![Stmt::Return(Some(e))],
                    None => {
                        self.missing.push(key.clone());
                        vec![Stmt::Throw(Expr::call(
                            Expr::ident("$abort"),
                            vec![Expr::Str(format!("missing intrinsic {key}"))],
                        ))]
                    }
                }
            }
            // Requested and never built. Calling one is a compiler bug; it
            // used to `return 0`, which is a value of whatever type the
            // caller expected.
            // A dropped function is never declared (`defined_functions`).
            FuncKind::Unbuilt | FuncKind::Dropped => vec![Stmt::Throw(Expr::call(
                Expr::ident("$abort"),
                vec![Expr::Str(format!("{} was never built", f.debug_name))],
            ))],
        };
        // The emitted text against the column, which is the one claim this
        // backend can check *independently* of the analysis: an `await` in a
        // function that is not `async` is not a slow artifact, it is a syntax
        // error. That holds of every arrow nested in the body as well, each
        // under its own `async`, so the check descends into them.
        //
        // This is deliberately not a second copy of the analysis. The audit's
        // F-2 finding was that a second copy existed at all; a cross-check that
        // has to be kept in step with the column is the same duplication under
        // another name. This one reads the printed statements.
        debug_assert!(
            !javascript::awaits_outside_async(&body, is_async),
            "{} is not printed `async`, but an `await` landed in its emitted \
             body, or in an arrow in it that is not `async` — `park`'s column \
             decides both, and the two answers have drifted",
            f.debug_name
        );

        Emitted {
            decl: Stmt::Func {
                name: if sync {
                    twin_symbol(&f.symbol)
                } else {
                    f.symbol.clone()
                },
                params,
                body,
                is_async,
            },
            consts: std::mem::take(&mut self.consts),
            missing: std::mem::take(&mut self.missing),
            places: std::mem::take(&mut self.func.places),
        }
    }

    /// Takes in a function a worker emitted: each constant it shared joins
    /// this generator's table, and the function's names for them become the
    /// table's.
    fn adopt(&mut self, e: Emitted) -> Stmt {
        let Emitted {
            mut decl,
            consts,
            missing,
            places,
        } = e;
        self.missing.extend(missing);
        if let (false, Stmt::Func { name, .. }) = (places.is_empty(), &decl) {
            self.places.insert(name.clone(), places);
        }
        if consts.is_empty() {
            return decl;
        }
        // The worker's name for constant `i` is `const_name(i)`. A constant
        // may hold an earlier one, so each is renamed before it is interned —
        // interning compares printed text.
        // Indexed by `i`, and read by the number a name spells.
        let mut names: Vec<String> = Vec::with_capacity(consts.len());
        let rename = |names: &[String], name: &mut String| {
            if let Some(shared) = const_index(name).and_then(|i| names.get(i)) {
                name.clone_from(shared);
            }
        };
        // Each passed `intern`'s test on the worker, so it is shared here too.
        for mut c in consts {
            javascript::rename_idents_in_expr(&mut c, &mut |n| rename(&names, n));
            let shared = self.share(c);
            names.push(shared);
        }
        javascript::rename_idents(std::slice::from_mut(&mut decl), &mut |n| rename(&names, n));
        decl
    }
}

/// Moves each chunk's functions out of the artifact and into a module of its
/// own, and gives each chunk the artifact's bindings.
///
/// **A chunk is a file, so it is a scope.** Everything it uses that it does not
/// declare — a helper the artifact also calls, an interned constant, a type
/// descriptor, a piece of the runtime — lives in the artifact, and the chunk
/// needs a name for it.
///
/// **The chunk does not import the artifact; the artifact hands it what it
/// needs.** An import would be a cycle, and this artifact is a module with a
/// top-level `await` in it: the fetch happens *during* the artifact's own
/// evaluation, so a chunk that waited for the artifact to finish evaluating
/// would be waiting for the call that is waiting for it. Node says
/// `unsettled top-level await` and exits 13. So the artifact emits a `$env<n>`
/// thunk holding every name that chunk uses, `$lazy` calls the chunk's `$bind`
/// with it the first time, and the chunk keeps them in `let`s of its own.
///
/// Neither side's names have to survive minification for that to work: the
/// object's keys and the member reads off it are strings, and the minifier
/// renames identifiers. Only `$bind` and the function the chunk was made for
/// are named across the boundary, and those two are the chunk's `roots`.
fn split_chunks(
    program: &Program,
    stmts: Vec<Stmt>,
    roots: Vec<String>,
) -> (Vec<Stmt>, Vec<String>, Vec<Output>) {
    if program.chunks.is_empty() {
        return (stmts, roots, Vec::new());
    }
    // Which chunk each function belongs to, by symbol. A function two chunks
    // both reach is in both of them: one copy each is a byte or two more than
    // a third file would be, and a third file is a second round trip.
    let mut moved: Vec<(String, Vec<usize>)> = Vec::new();
    for (n, chunk) in program.chunks.iter().enumerate() {
        for member in &chunk.members {
            match moved.iter_mut().find(|(s, _)| s == member) {
                Some((_, chunks)) => chunks.push(n),
                None => moved.push((member.clone(), vec![n])),
            }
        }
    }
    let chunk_of = |name: &str| {
        moved
            .iter()
            .find(|(s, _)| s == name)
            .map(|(_, c)| c.as_slice())
            .unwrap_or_default()
    };

    // A plain twin goes wherever the body it is a twin of goes.
    let chunks_of = |s: &Stmt| match s {
        Stmt::Func { name, .. } => chunk_of(name.strip_suffix(TWIN).unwrap_or(name)),
        _ => &[],
    };
    let (moving, mut kept): (Vec<Stmt>, Vec<Stmt>) =
        stmts.into_iter().partition(|s| !chunks_of(s).is_empty());
    let bodies = (0..program.chunks.len()).map(|n| {
        moving
            .iter()
            .filter(|s| chunks_of(s).contains(&n))
            .cloned()
            .collect::<Vec<Stmt>>()
    });

    // What the artifact declares, so that a name a chunk uses can be sorted
    // into "the artifact has it" and "the chunk brought it".
    let declared: HashSet<String> = kept
        .iter()
        .filter_map(|s| match s {
            Stmt::Func { name, .. } | Stmt::Var { name, .. } => Some(name.clone()),
            Stmt::RawDecl(decl) => Some(decl.name.to_string()),
            _ => None,
        })
        .collect();

    let mut chunks = Vec::new();
    let mut envs = Vec::new();
    for (n, (chunk, body)) in program.chunks.iter().zip(bodies).enumerate() {
        let own: HashSet<String> = body
            .iter()
            .filter_map(|s| match s {
                Stmt::Func { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        let mut used: HashSet<&str> = HashSet::default();
        for s in &body {
            javascript::collect_idents_in(s, &mut used);
        }
        // Sorted, because a `HashSet` is not an order and two builds of one
        // tree write identical bytes.
        let mut borrowed: Vec<String> = used
            .into_iter()
            .filter(|u| !own.contains(*u) && declared.contains(*u))
            .map(str::to_owned)
            .collect();
        borrowed.sort();

        let entry = program.funcs.get(chunk.root).symbol.clone();
        // The artifact's side: one hoisted function per chunk, so that the
        // epilogue can reach it whatever order the declarations came out in.
        envs.push(Stmt::Func {
            name: env_name(n),
            params: Vec::new(),
            body: vec![Stmt::Return(Some(Expr::Object(
                borrowed
                    .iter()
                    .map(|b| (b.clone(), Expr::ident(b.clone())))
                    .collect(),
            )))],
            is_async: false,
        });

        // The chunk's side: a slot per borrowed name, and the one function that
        // fills them. Always emitted, even for a chunk that borrows nothing, so
        // that `$lazy` has one thing to call rather than a condition.
        let mut stmts: Vec<Stmt> = borrowed
            .iter()
            .map(|b| Stmt::Var {
                kind: VarKind::Let,
                name: b.clone(),
                init: None,
            })
            .collect();
        stmts.push(Stmt::Func {
            name: String::from(BIND),
            params: vec![String::from("m")],
            body: borrowed
                .iter()
                .map(|b| {
                    Stmt::Expr(Expr::Assign {
                        target: Box::new(Expr::ident(b.clone())),
                        value: Box::new(Expr::member(Expr::ident("m"), b)),
                    })
                })
                .collect(),
            is_async: false,
        });
        stmts.extend(body);
        stmts.push(Stmt::Raw(format!("export{{{BIND},{entry}}};")));
        chunks.push(Output {
            stmts,
            // The two names the artifact reads off this module.
            roots: vec![String::from(BIND), entry],
            missing_intrinsics: Vec::new(),
            waits: Vec::new(),
            chunks: Vec::new(),
            places: HashMap::default(),
        });
    }

    kept.extend(envs);
    (kept, roots, chunks)
}

/// Whether this artifact reaches a node module by name.
///
/// Two are reached, and they are not the same module. `runtime.js`'s `$fsp` is
/// `node:fs/promises`, which every `FileSystem` method waits on; `$fs` is the
/// synchronous `fs`, and it answers the two writers that must not wait —
/// `$writeRaw`, behind `Stdout.writeBytes`, and `$write`, which empties the
/// buffered streams on the exit path, where an asynchronous write is truncated
/// by `process.exit` (buri-lang/buri#37, buri-lang/buri#42).
///
/// So every artifact that starts itself needs it, and an entry a `js` file
/// calls — a page's, a worker's — does not: neither has a `process.exit` to
/// lose a write to, neither has a descriptor to write synchronously to, and —
/// this is why the answer is not simply `true` — a bundler would try to
/// resolve `node:module` for a browser, and a host such as a worker runtime
/// deploys with no node under it at all. One that reaches `FileSystem` or `writeBytes`
/// still gets the prologue, guarded, and `$fs` says out loud that the platform
/// grants neither.
///
/// `Stdin` is on neither side of this: it reads `process.stdin`, which is a
/// global rather than a module.
fn needs_require(program: &Program) -> bool {
    if program.hosted.exports.is_empty() {
        return true;
    }
    program.funcs.iter().any(|f| {
        f.intrinsic_key().is_some_and(|k| {
            k.starts_with("host.HostFileSystem.") || k == "host.HostStdout.writeBytes"
        })
    })
}

/// The dispatch parameter of a multi-entry loop. Every local a body can name
/// is `name_index` or `vN` (`local_name`), and every temporary is `$tN`, so
/// this collides with neither.
const DISPATCH: &str = "$w";

/// Whether this expression's own tail position holds a jump back to the top of
/// the enclosing loop.
///
/// A jump is statements — assignments and a `continue` — so an operator whose
/// right operand holds one cannot stay an expression. A jump into *another*
/// function's loop is an ordinary call and does not count.
fn has_tail_continue(e: &typed::Expr) -> bool {
    match &e.kind {
        ExprKind::Continue { func, .. } => func.is_none(),
        ExprKind::Block { tail: Some(t), .. } => has_tail_continue(t),
        ExprKind::If { then, else_, .. } => has_tail_continue(then) || has_tail_continue(else_),
        ExprKind::Match { arms, .. } => arms.iter().any(|a| has_tail_continue(&a.body)),
        ExprKind::And { rhs, .. } | ExprKind::Or { rhs, .. } => has_tail_continue(rhs),
        _ => false,
    }
}

/// How many entries this function's body loops over, if it loops at all.
///
/// A `Loop` is always the whole body: `middle::tail_calls` puts it there and
/// nothing else produces one, so this is a look at the root rather than a
/// search.
fn loop_entries(f: &monomorphize::Func) -> Option<usize> {
    match &f.body()?.kind {
        ExprKind::Loop { entries } => Some(entries.len()),
        _ => None,
    }
}

/// The descriptor a generated call passes to a runtime function.
pub fn descriptor_name(i: usize) -> String {
    format!("$D{i}")
}

fn eq_name(i: usize) -> String {
    format!("$eqD{i}")
}

/// `a == b` at a float: `===` widened by the one pair it denies.
///
/// SPEC 7.2 rules `NaN == NaN`, and SPEC 6.2 keeps `-0.0 == 0.0`. `Object.is`
/// answers the first and gets the second wrong, so the test is spelled out.
///
/// Inline only where both operands may be written twice, which is a name, a
/// literal, or a projection of one — the shapes a compiled comparison reads
/// out of an aggregate. `$feq` is the same test for everything else, and is
/// tree-shaken away in a program that never needs it.
/// `BigInt.asIntN(bits, v)`: the low `bits` of a `BigInt`, read as signed.
pub(crate) fn as_int_n(bits: u32, v: Expr) -> Expr {
    Expr::call(
        Expr::member(Expr::ident("BigInt"), "asIntN"),
        vec![Expr::Num(F64(f64::from(bits))), v],
    )
}

/// The unsigned half of [`as_int_n`].
pub(crate) fn as_uint_n(bits: u32, v: Expr) -> Expr {
    Expr::call(
        Expr::member(Expr::ident("BigInt"), "asUintN"),
        vec![Expr::Num(F64(f64::from(bits))), v],
    )
}

pub(crate) fn float_eq(a: Expr, b: Expr) -> Expr {
    if !a.is_duplicable() || !b.is_duplicable() {
        return Expr::call(Expr::ident("$feq"), vec![a, b]);
    }
    Expr::bin(
        BinOp::Or,
        Expr::bin(BinOp::StrictEq, a.clone(), b.clone()),
        Expr::bin(
            BinOp::And,
            Expr::bin(BinOp::StrictNe, a.clone(), a),
            Expr::bin(BinOp::StrictNe, b.clone(), b),
        ),
    )
}

/// How a value of a described type is compared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EqKind {
    /// `a === b` says it: an integer, a string, a boolean, `()`, or an enum
    /// whose every variant is payload-free and so is a bare number.
    Identity,
    /// A float, where `===` is wrong in exactly one pair: SPEC 7.2 rules
    /// `NaN == NaN` and `===` denies it.
    Float,
    /// An aggregate whose shape is known, compiled into its own function.
    Compiled,
    /// `Option` — whose nesting the runtime boxes — and anything with no
    /// structural description. Both stay with the generic walker, which is
    /// already exactly right for them.
    Generic,
}

fn local_name(i: usize, original: &str) -> String {
    // Distinct per local even when a name is shadowed, which Buri allows both
    // in nested scopes and within one block. Built in one buffer.
    let mut name = String::with_capacity(original.len().saturating_add(8));
    // A source name starts with a letter or `_`, and a generated one is a word,
    // so the result is an identifier; with nothing kept it is still `_<i>`.
    // A byte of a character past ASCII is never kept, so bytes do.
    let kept = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    name.extend(original.bytes().filter(kept).map(char::from));
    name.push('_');
    javascript::push_int(&mut name, i as i64);
    name
}

impl<'a> Gen<'a> {
    pub(crate) fn runtime_has(&self, name: &str) -> bool {
        runtime_names().binary_search(&name).is_ok()
    }

    /// The primitive a value of `ty` is: its own, or the word a `derive
    /// Flags` struct is stored in.
    pub(crate) fn prim_of(&self, ty: &Ty) -> Option<Prim> {
        self.tables
            .as_prim(ty)
            .or_else(|| self.tables.flags_word_of(ty))
    }

    pub(crate) fn prim_op_pub(&mut self, op: PrimOp, prim: Prim, args: [Expr; 2]) -> Expr {
        self.prim_op(op, prim, args, None)
    }

    pub(crate) fn prim_unary_pub(&mut self, op: UnaryOp, prim: Prim, arg: Expr) -> Expr {
        self.prim_unary(op, prim, arg, None)
    }

    /// A callee that still names a declaration rather than a concrete function
    /// means this tree never went through monomorphization. Unreachable in the
    /// real pipeline; emitted rather than panicked so a caller assembling a
    /// program by hand gets a located failure instead of a compiler crash.
    /// Runs `f` with sharing disabled, restoring the previous setting however
    /// `f` returns. A hand-written save/restore pair is one early exit away
    /// from leaving every later constant in the program unshared.
    fn inside_context<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let was = std::mem::replace(&mut self.in_context, true);
        let out = f(self);
        self.in_context = was;
        out
    }

    fn abort_unmonomorphized(&mut self) -> Expr {
        Expr::call(
            Expr::ident("$abort"),
            vec![Expr::Str("call was never monomorphized".to_string())],
        )
    }

    fn fresh(&mut self) -> String {
        self.func.temp = self.func.temp.saturating_add(1);
        format!("$t{}", self.func.temp)
    }

    /// The JavaScript name of a local of the function being emitted.
    fn local_name_of(&self, local: &LocalId) -> String {
        let locals = self.func.locals;
        self.func
            .names
            .get(*local)
            .get_or_init(|| local_name(local.index(), &locals.get(*local).name))
            .clone()
    }

    /// Shares a constant aggregate instead of rebuilding it.
    ///
    /// `Shape.Empty` is `[0]`, and writing it in a loop allocated an array per
    /// iteration for a value with no contents. Every value in the language is
    /// immutable and nothing in the runtime writes through one, so two
    /// occurrences of the same constant can be the same object: no expression
    /// can tell. The runtime already does this by hand for `None`.
    ///
    /// Only aggregates built entirely from literals qualify, and one built
    /// inside a `context { .. }` never does — a context is a live effect
    /// handle, and the runtime *does* write through those.
    fn intern(&mut self, items: Vec<Expr>) -> Expr {
        if self.in_context || items.is_empty() || !items.iter().all(shareable) {
            return Expr::Array(items);
        }
        Expr::ident(self.share(Expr::Array(items)))
    }

    /// The name of the shared constant `e`, made if it is new.
    fn share(&mut self, e: Expr) -> String {
        let key = javascript::print_expr(&e);
        if let Some(i) = self.const_index.get(&key) {
            return const_name(*i);
        }
        let i = self.consts.len();
        self.consts.push(e);
        self.const_index.insert(key, i);
        const_name(i)
    }

    // -----------------------------------------------------------------------
    // Inlining the standard library's bodiless declarations
    // -----------------------------------------------------------------------

    /// The expansion of a call to an intrinsic, in place of a call to the
    /// one-line function that forwards to it.
    ///
    /// Most of `core/*` is declared without a body, and each such declaration
    /// becomes its own top-level function whose whole content is
    /// `return $str_trim(self);`. Every use then costs a real call frame for a
    /// call it is about to make anyway. Expanding at the call site removes
    /// both, and the wrapper itself falls out of the artifact once nothing
    /// names it — except where something still does, through `FuncRef`, which is
    /// why the declaration is still emitted.
    ///
    /// Three things have to hold before an expansion may replace a call, and
    /// they are all about the arguments, because a call binds them and an
    /// expansion pastes them:
    ///
    ///  * no argument may be used twice, or the work would run twice;
    ///  * no argument may land under a `?:` branch, or it might not run at all;
    ///  * arguments must appear in the order they were written, because
    ///    evaluation order is specified (SPEC 8.2).
    ///
    /// A literal argument is exempt from all three: duplicating, skipping or
    /// reordering one is unobservable.
    ///
    /// The expansion takes `args` where it can; they are left as they were
    /// whenever it answers `None`.
    fn inline_intrinsic(
        &mut self,
        index: FuncIdx,
        waits: bool,
        args: &mut Vec<Expr>,
    ) -> Option<Expr> {
        // Copied out of `self` so the callee's borrow does not outlive the
        // `&mut self` the expansion needs.
        let program = self.program;
        let callee = program.funcs.get(index);
        if callee.body().is_some() {
            return None;
        }
        let key = callee.intrinsic_key()?;
        // A `js` file's method is awaited and its answer converted, which is
        // the wrapper's own body and nothing a caller should paste.
        if program.hosted.js_implemented.contains(key) {
            return None;
        }

        let probed = (index, waits, args.len());
        if !self.expansions.contains_key(&probed) {
            let expansion = self.expansion(waits, key, args.len(), callee);
            self.expansions.insert(probed, expansion);
        }
        let reads = self.expansions.get(&probed)?.as_ref()?;
        // Where the expansion reads each argument that isn't a literal: at
        // most once, unconditionally, and after the argument before it.
        let mut next = 0usize;
        for (at, arg) in reads.iter().zip(args.iter()) {
            if arg.is_pure_literal() {
                continue;
            }
            match at.as_slice() {
                [] => {}
                [(k, false)] if *k >= next => next = k.saturating_add(1),
                _ => return None,
            }
        }

        self.intrinsic(waits, key, args, callee)
    }

    /// The [`Expansion`] of a call to `callee`, built against placeholders
    /// purely to see what it does with each argument; `None` where it has no
    /// expansion or one too large to paste.
    fn expansion(
        &mut self,
        waits: bool,
        key: &str,
        arity: usize,
        callee: &monomorphize::Func,
    ) -> Option<Expansion> {
        crate::profile::work(crate::profile::Work::JsIntrinsicExpansionsProbed, 1);
        let names: Vec<String> = (0..arity).map(|i| format!("$$arg{i}")).collect();
        let mut probe: Vec<Expr> = names.iter().map(|n| Expr::ident(n.clone())).collect();
        let shape = self.intrinsic(waits, key, &mut probe, callee)?;
        if js_size(&shape) > MAX_INLINE_INTRINSIC {
            return None;
        }
        let mut reads = Vec::new();
        survey_args(&shape, false, &mut reads);
        Some(
            names
                .iter()
                .map(|name| {
                    reads
                        .iter()
                        .enumerate()
                        .filter(|(_, (read, _))| read == name)
                        .map(|(k, &(_, conditional))| (k, conditional))
                        .collect()
                })
                .collect(),
        )
    }
}

/// A call worth replacing is small; anything larger is cheaper as a call.
/// `signum` and the checked-arithmetic expansions sit above this deliberately.
const MAX_INLINE_INTRINSIC: usize = 8;

/// How many fields a functional update will write out in full before falling
/// back to copying the base and patching it.
const MAX_SPELLED_UPDATE: usize = 8;

/// Whether a divisor is written down and is not zero.
fn nonzero_literal(e: &Expr) -> bool {
    match e {
        Expr::Num(F64(n)) => *n != 0.0,
        Expr::BigInt(s) => s != "0",
        _ => false,
    }
}

/// Whether an element is a constant, so an aggregate holding it is one too.
/// A name qualifies only when it is another shared constant.
fn shareable(e: &Expr) -> bool {
    match e {
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined => true,
        Expr::Ident(n) => n.starts_with("$k"),
        Expr::Array(xs) => xs.iter().all(shareable),
        _ => false,
    }
}

/// Whether [`Gen::test`] can say anything about this pattern, so building the
/// subject it would be asked about is worth it.
fn tested(p: &typed::Pattern) -> bool {
    match &p.kind {
        PatKind::Wild | PatKind::Unit | PatKind::Error | PatKind::Int(..) | PatKind::Float(_) => {
            false
        }
        PatKind::Bind { sub, .. } => sub.as_ref().is_some_and(|s| tested(s)),
        _ => true,
    }
}

/// Whether [`Gen::bind`] or [`Gen::bind_assignments`] does anything for this
/// pattern, so building the subject they would be handed is worth it. An
/// or-pattern's bindings are its test's to assign.
fn binds(p: &typed::Pattern) -> bool {
    !matches!(
        &p.kind,
        PatKind::Wild
            | PatKind::Unit
            | PatKind::Error
            | PatKind::Int(..)
            | PatKind::Float(_)
            | PatKind::Bool(_)
            | PatKind::Number { .. }
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Or(_)
    )
}

fn const_name(i: usize) -> String {
    format!("$k{i}")
}

/// The `i` whose [`const_name`] `name` is, if it is one. Nothing else the
/// emitter names is `$k` and a number: a local is `<word>_<i>`, and the
/// runtime's `$k` names go on with a letter.
fn const_index(name: &str) -> Option<usize> {
    name.strip_prefix("$k")?.parse().ok()
}

/// Whether values of `ty` can hold a mutable/shared aggregate in JS.
/// Primitives, `Flags` bitmasks, payloadless enums, and `Option`s of those
/// are represented as JS primitives/`undefined`, so `$fromShared` is a no-op.
fn can_be_shared(tables: &Tables, ty: &Ty) -> bool {
    if tables.as_prim(ty).is_some() || tables.flags_word_of(ty).is_some() {
        return false;
    }
    if let Some(payload) = tables.option_payload(ty) {
        return can_be_shared(tables, payload);
    }
    if let crate::compiler::semantics::types::TyKind::Con(con, _) = ty.kind() {
        if let TyDef::Enum { variants } = &tables.tycon(*con).def {
            if variants.iter().all(|v| v.fields.is_empty()) {
                return false;
            }
        }
    }
    true
}

/// Compacts a generated CSS stylesheet for Release builds by removing
/// `/* ... */` comments, collapsing runs of whitespace, and dropping spaces
/// adjacent to CSS punctuators while keeping string literals intact.
fn minify_css(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    let is_punct = |b: u8| matches!(b, b':' | b';' | b'{' | b'}' | b',' | b'>' | b'+' | b'~');
    while let Some(&b) = bytes.get(i) {
        match b {
            b'/' if bytes.get(i.saturating_add(1)) == Some(&b'*') => {
                i = i.saturating_add(2);
                while let Some(&c) = bytes.get(i) {
                    if c == b'*' && bytes.get(i.saturating_add(1)) == Some(&b'/') {
                        i = i.saturating_add(2);
                        break;
                    }
                    i = i.saturating_add(1);
                }
            }
            b'"' | b'\'' => {
                let quote = b;
                out.push(char::from(quote));
                i = i.saturating_add(1);
                let mut esc = false;
                while let Some(&c) = bytes.get(i) {
                    let ch = css.get(i..).and_then(|s| s.chars().next()).unwrap_or(' ');
                    out.push(ch);
                    i = i.saturating_add(ch.len_utf8());
                    if !esc && c == quote {
                        break;
                    }
                    esc = !esc && c == b'\\';
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                while bytes
                    .get(i)
                    .is_some_and(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    i = i.saturating_add(1);
                }
                let prev = out.as_bytes().last().copied().unwrap_or(0);
                let next = bytes.get(i).copied().unwrap_or(0);
                if prev != 0 && next != 0 && !is_punct(prev) && !is_punct(next) {
                    out.push(' ');
                }
            }
            b'}' => {
                if out.ends_with(';') {
                    out.pop();
                }
                out.push('}');
                i = i.saturating_add(1);
            }
            _ => {
                let ch = css.get(i..).and_then(|s| s.chars().next()).unwrap_or(' ');
                out.push(ch);
                i = i.saturating_add(ch.len_utf8());
            }
        }
    }
    out
}

/// Whether `e` mentions any descriptor `$Dj` with `j >= min`.
fn expr_refs_desc_ge(e: &Expr, min: usize) -> bool {
    match e {
        Expr::Ident(name) => name
            .strip_prefix("$D")
            .and_then(|s| s.parse::<usize>().ok())
            .is_some_and(|j| j >= min),
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter().any(|x| expr_refs_desc_ge(x, min)),
        Expr::Object(fields) => fields.iter().any(|(_, x)| expr_refs_desc_ge(x, min)),
        Expr::Member { obj: x, .. }
        | Expr::Unary { operand: x, .. }
        | Expr::Arrow { body: x, .. }
        | Expr::Await(x)
        | Expr::Spread(x) => expr_refs_desc_ge(x, min),
        Expr::Index { obj: a, index: b }
        | Expr::Binary { lhs: a, rhs: b, .. }
        | Expr::Assign {
            target: a,
            value: b,
        } => expr_refs_desc_ge(a, min) || expr_refs_desc_ge(b, min),
        Expr::Call { callee, args } => {
            expr_refs_desc_ge(callee, min) || args.iter().any(|a| expr_refs_desc_ge(a, min))
        }
        Expr::Cond { test, cons, alt } => {
            expr_refs_desc_ge(test, min)
                || expr_refs_desc_ge(cons, min)
                || expr_refs_desc_ge(alt, min)
        }
        Expr::ArrowBlock { body, .. } => body.iter().any(|s| stmt_refs_desc_ge(s, min)),
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined => false,
    }
}

fn stmt_refs_desc_ge(s: &Stmt, min: usize) -> bool {
    match s {
        Stmt::Var { init: Some(e), .. }
        | Stmt::Return(Some(e))
        | Stmt::Expr(e)
        | Stmt::Throw(e)
        | Stmt::ExportDefault(e) => expr_refs_desc_ge(e, min),
        Stmt::Func { body, .. } | Stmt::Block(body) => {
            body.iter().any(|st| stmt_refs_desc_ge(st, min))
        }
        Stmt::If { cond, then, else_ } => {
            expr_refs_desc_ge(cond, min)
                || then.iter().any(|st| stmt_refs_desc_ge(st, min))
                || else_.iter().any(|st| stmt_refs_desc_ge(st, min))
        }
        Stmt::While { cond, body } => {
            expr_refs_desc_ge(cond, min) || body.iter().any(|st| stmt_refs_desc_ge(st, min))
        }
        Stmt::Switch { disc, cases } => {
            expr_refs_desc_ge(disc, min)
                || cases.iter().any(|(l, b)| {
                    l.as_ref().is_some_and(|e| expr_refs_desc_ge(e, min))
                        || b.iter().any(|st| stmt_refs_desc_ge(st, min))
                })
        }
        Stmt::Var { init: None, .. }
        | Stmt::Return(None)
        | Stmt::Break
        | Stmt::Continue
        | Stmt::Raw(_)
        | Stmt::RawDecl(_) => false,
    }
}

fn count_const_refs_expr(e: &Expr, counts: &mut [u32]) {
    match e {
        Expr::Ident(name) => {
            if let Some(c) = const_index(name).and_then(|i| counts.get_mut(i)) {
                *c = c.saturating_add(1);
            }
        }
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter().for_each(|x| count_const_refs_expr(x, counts)),
        Expr::Object(fields) => fields
            .iter()
            .for_each(|(_, x)| count_const_refs_expr(x, counts)),
        Expr::Member { obj: x, .. }
        | Expr::Unary { operand: x, .. }
        | Expr::Arrow { body: x, .. }
        | Expr::Await(x)
        | Expr::Spread(x) => count_const_refs_expr(x, counts),
        Expr::Index { obj: a, index: b }
        | Expr::Binary { lhs: a, rhs: b, .. }
        | Expr::Assign {
            target: a,
            value: b,
        } => {
            count_const_refs_expr(a, counts);
            count_const_refs_expr(b, counts);
        }
        Expr::Call { callee, args } => {
            count_const_refs_expr(callee, counts);
            args.iter().for_each(|a| count_const_refs_expr(a, counts));
        }
        Expr::Cond { test, cons, alt } => {
            count_const_refs_expr(test, counts);
            count_const_refs_expr(cons, counts);
            count_const_refs_expr(alt, counts);
        }
        Expr::ArrowBlock { body, .. } => body.iter().for_each(|s| count_const_refs_stmt(s, counts)),
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Undefined => {}
    }
}

fn count_const_refs_stmt(s: &Stmt, counts: &mut [u32]) {
    match s {
        Stmt::Var { init: Some(e), .. }
        | Stmt::Return(Some(e))
        | Stmt::Expr(e)
        | Stmt::Throw(e)
        | Stmt::ExportDefault(e) => count_const_refs_expr(e, counts),
        Stmt::Func { body, .. } | Stmt::Block(body) => {
            body.iter().for_each(|st| count_const_refs_stmt(st, counts))
        }
        Stmt::If { cond, then, else_ } => {
            count_const_refs_expr(cond, counts);
            then.iter().for_each(|st| count_const_refs_stmt(st, counts));
            else_
                .iter()
                .for_each(|st| count_const_refs_stmt(st, counts));
        }
        Stmt::While { cond, body } => {
            count_const_refs_expr(cond, counts);
            body.iter().for_each(|st| count_const_refs_stmt(st, counts));
        }
        Stmt::Switch { disc, cases } => {
            count_const_refs_expr(disc, counts);
            for (l, b) in cases {
                if let Some(e) = l {
                    count_const_refs_expr(e, counts);
                }
                b.iter().for_each(|st| count_const_refs_stmt(st, counts));
            }
        }
        Stmt::Var { init: None, .. }
        | Stmt::Return(None)
        | Stmt::Break
        | Stmt::Continue
        | Stmt::Raw(_)
        | Stmt::RawDecl(_) => {}
    }
}

fn replace_const_ref_expr(e: &mut Expr, target: &str, replacement: &Expr) -> bool {
    match e {
        Expr::Ident(name) if name == target => {
            *e = replacement.clone();
            true
        }
        Expr::Array(xs) | Expr::Seq(xs) => xs
            .iter_mut()
            .any(|x| replace_const_ref_expr(x, target, replacement)),
        Expr::Object(fields) => fields
            .iter_mut()
            .any(|(_, x)| replace_const_ref_expr(x, target, replacement)),
        Expr::Member { obj: x, .. }
        | Expr::Unary { operand: x, .. }
        | Expr::Arrow { body: x, .. }
        | Expr::Await(x)
        | Expr::Spread(x) => replace_const_ref_expr(x, target, replacement),
        Expr::Index { obj: a, index: b }
        | Expr::Binary { lhs: a, rhs: b, .. }
        | Expr::Assign {
            target: a,
            value: b,
        } => {
            replace_const_ref_expr(a, target, replacement)
                || replace_const_ref_expr(b, target, replacement)
        }
        Expr::Call { callee, args } => {
            replace_const_ref_expr(callee, target, replacement)
                || args
                    .iter_mut()
                    .any(|a| replace_const_ref_expr(a, target, replacement))
        }
        Expr::Cond { test, cons, alt } => {
            replace_const_ref_expr(test, target, replacement)
                || replace_const_ref_expr(cons, target, replacement)
                || replace_const_ref_expr(alt, target, replacement)
        }
        Expr::ArrowBlock { body, .. } => body
            .iter_mut()
            .any(|s| replace_const_ref_stmt(s, target, replacement)),
        _ => false,
    }
}

fn replace_const_ref_stmt(s: &mut Stmt, target: &str, replacement: &Expr) -> bool {
    match s {
        Stmt::Var { init: Some(e), .. }
        | Stmt::Return(Some(e))
        | Stmt::Expr(e)
        | Stmt::Throw(e)
        | Stmt::ExportDefault(e) => replace_const_ref_expr(e, target, replacement),
        _ => false,
    }
}

/// The artifact's thunk holding everything chunk `n` borrows from it.
fn env_name(n: usize) -> String {
    format!("$env{n}")
}

/// What every chunk exports to receive that thunk. One name, because `$lazy`
/// calls it for every chunk and a name per chunk would be a name to look up.
const BIND: &str = "$bind";

/// Every name an expansion reads, in evaluation order, and whether a branch
/// decides if the read runs.
fn survey_args<'e>(e: &'e Expr, under_cond: bool, out: &mut Vec<(&'e str, bool)>) {
    if let Expr::Ident(name) = e {
        out.push((name, under_cond));
        return;
    }
    match e {
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter().for_each(|x| survey_args(x, under_cond, out)),
        Expr::Object(fs) => fs.iter().for_each(|(_, v)| survey_args(v, under_cond, out)),
        Expr::Member { obj, .. } => survey_args(obj, under_cond, out),
        Expr::Index { obj, index } => {
            survey_args(obj, under_cond, out);
            survey_args(index, under_cond, out);
        }
        Expr::Call { callee, args } => {
            survey_args(callee, under_cond, out);
            args.iter().for_each(|a| survey_args(a, under_cond, out));
        }
        Expr::Unary { operand, .. } => survey_args(operand, under_cond, out),
        Expr::Binary { op, lhs, rhs } => {
            survey_args(lhs, under_cond, out);
            // The right side of `&&` and `||` is itself conditional.
            let rhs_cond = match op {
                BinOp::And | BinOp::Or => true,
                _ => under_cond,
            };
            survey_args(rhs, rhs_cond, out);
        }
        Expr::Cond { test, cons, alt } => {
            survey_args(test, under_cond, out);
            survey_args(cons, true, out);
            survey_args(alt, true, out);
        }
        Expr::Assign { target, value } => {
            survey_args(target, under_cond, out);
            survey_args(value, under_cond, out);
        }
        Expr::Arrow { body, .. } => survey_args(body, true, out),
        Expr::ArrowBlock { .. } => {}
        Expr::Await(x) => survey_args(x, under_cond, out),
        Expr::Spread(x) => survey_args(x, under_cond, out),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Closures created inside a tail loop
// ---------------------------------------------------------------------------
//
// A tail loop rebinds its parameters in place, which is exact for everything
// that reads them within the iteration that wrote them. A closure is the one
// thing that does not: it holds the *slot*, and by the time it runs the loop
// has moved on, so it reads the value the loop stopped at rather than the one
// its iteration had.
//
// Elm generates the same shape and has had precisely this silent miscompile
// open since 2016 (elm/compiler#2268). ReScript and Gleam avoid it by giving
// every iteration its own binding for the parameters: the parameter itself
// becomes a write-only carrier, and the loop body opens with `const p = $pN;`,
// re-executed on each `continue`. Reads then see the iteration's value and a
// closure captures a binding no later iteration can reach.
//
// That fix used to live here, over the emitted statements, and it is now
// `middle::tail_calls::snapshot_captures` over the tree — because it is a
// property of the *rewrite* that introduced the loop, and a backend that
// forgot it would have the bug back. What arrives here is already a body whose
// captured parameters are read out of a per-iteration `let`, so there is
// nothing left for this file to do about it.

/// The bitwise operators at a known integer width, where the answer follows
/// from the operands alone.
///
/// Two literals fold outright; and `x | 0`, `x ^ 0`, `x & 0`, `x & x`, `x | x`
/// and `x ^ x` are answers without an operation. Dropping an operand is only
/// legal when it is pure, because the drop would take its effect with it —
/// `x | 0` needs no such condition, since it keeps `x` and evaluates it once.
fn fold_bitwise(op: PrimOp, p: Prim, a: &Expr, b: &Expr) -> Option<Expr> {
    if !matches!(op, PrimOp::BitAnd | PrimOp::BitOr | PrimOp::BitXor) {
        return None;
    }
    if let (Some(x), Some(y)) = (int_literal(a), int_literal(b)) {
        return narrow_literal(
            p,
            match op {
                PrimOp::BitAnd => x & y,
                PrimOp::BitOr => x | y,
                _ => x ^ y,
            },
        );
    }
    let zero_of_p = || {
        if p.is_bigint() {
            Expr::BigInt("0".into())
        } else {
            Expr::Num(F64(0.0))
        }
    };
    // A zero on either side. `&` answers zero and needs the other operand
    // gone, so it has to be pure; `|` and `^` answer the other operand and
    // keep it exactly where it was.
    for (zero, other) in [(a, b), (b, a)] {
        if int_literal(zero) != Some(0) {
            continue;
        }
        return match op {
            PrimOp::BitAnd if other.is_pure() => Some(zero_of_p()),
            PrimOp::BitOr | PrimOp::BitXor => Some(other.clone()),
            _ => None,
        };
    }
    // Both sides the same value, read twice, and `same_as` answers only for pure
    // ones — so folding drops a read and nothing else.
    if a.same_as(b) {
        return match op {
            PrimOp::BitAnd | PrimOp::BitOr => Some(a.clone()),
            _ => Some(zero_of_p()),
        };
    }
    None
}

/// `v` narrowed to the unsigned width of `p`, which is at most 32 bits.
fn umask(v: Expr, p: Prim) -> Expr {
    Expr::call(
        Expr::ident("$umask"),
        vec![v, Expr::Num(F64(p.bits() as f64))],
    )
}

/// An integer literal's value. An integer's `number` is always whole and
/// finite.
fn int_literal(e: &Expr) -> Option<i128> {
    match e {
        Expr::Num(F64(n)) => Some(*n as i128),
        Expr::BigInt(s) => s.parse::<i128>().ok(),
        _ => None,
    }
}

/// `v` as a literal of the integer `p`, wrapped to its width.
fn narrow_literal(p: Prim, v: i128) -> Option<Expr> {
    let bits = p.bits();
    // The folder computes in an `i128`, so a width it cannot hold every
    // value of stays an operation rather than becoming a wrong literal.
    // Only integers reach here, so `bits` is at least 8.
    if bits > 64 {
        return None;
    }
    let masked = v & ((1i128 << bits) - 1);
    let signed = if p.is_signed() && masked >= (1i128 << (bits - 1)) {
        masked - (1i128 << bits)
    } else {
        masked
    };
    if p.is_bigint() {
        return Some(Expr::BigInt(signed.to_string()));
    }
    // At most 32 bits, which a double holds exactly.
    Some(Expr::Num(F64(signed as f64)))
}

/// Whether an expression reads `name`.
fn reads_ident(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Ident(n) => n == name,
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter().any(|x| reads_ident(x, name)),
        Expr::Object(fs) => fs.iter().any(|(_, v)| reads_ident(v, name)),
        Expr::Member { obj, .. } => reads_ident(obj, name),
        Expr::Index { obj, index } => reads_ident(obj, name) || reads_ident(index, name),
        Expr::Call { callee, args } => std::iter::once(&**callee)
            .chain(args)
            .any(|a| reads_ident(a, name)),
        Expr::Unary { operand, .. } => reads_ident(operand, name),
        Expr::Binary { lhs, rhs, .. } => reads_ident(lhs, name) || reads_ident(rhs, name),
        Expr::Cond { test, cons, alt } => {
            reads_ident(test, name) || reads_ident(cons, name) || reads_ident(alt, name)
        }
        Expr::Arrow { body, .. } => reads_ident(body, name),
        // A closure body is not walked, so a capture is assumed to read
        // everything: the conservative answer is the safe one here. No
        // argument assigns, so an assignment gets the same answer unwalked.
        Expr::ArrowBlock { .. } | Expr::Assign { .. } => true,
        Expr::Await(x) => reads_ident(x, name),
        Expr::Spread(x) => reads_ident(x, name),
        _ => false,
    }
}

/// Node count, for the size gate.
fn js_size(e: &Expr) -> usize {
    1 + match e {
        Expr::Array(xs) | Expr::Seq(xs) => xs.iter().map(js_size).sum::<usize>(),
        Expr::Object(fs) => fs.iter().map(|(_, v)| js_size(v)).sum(),
        Expr::Member { obj, .. } => js_size(obj),
        Expr::Index { obj, index } => js_size(obj) + js_size(index),
        Expr::Call { callee, args } => js_size(callee) + args.iter().map(js_size).sum::<usize>(),
        Expr::Unary { operand, .. } => js_size(operand),
        Expr::Binary { lhs, rhs, .. } => js_size(lhs) + js_size(rhs),
        Expr::Cond { test, cons, alt } => js_size(test) + js_size(cons) + js_size(alt),
        Expr::Assign { target, value } => js_size(target) + js_size(value),
        Expr::Arrow { body, .. } => js_size(body),
        Expr::Await(x) => js_size(x),
        Expr::Spread(x) => js_size(x),
        _ => 0,
    }
}

impl<'a> Gen<'a> {
    // -----------------------------------------------------------------------
    // Statement position
    // -----------------------------------------------------------------------

    /// Emits `e` in tail position: the statements end with a `return`.
    fn tail(&mut self, e: &typed::Expr, out: &mut Vec<Stmt>) {
        self.mark_locals(e, out);
        match &e.kind {
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.stmt(s, out);
                }
                match tail {
                    Some(t) => self.tail(t, out),
                    None => out.push(Stmt::Return(Some(Expr::Num(F64(0.0))))),
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let c = self.expr(cond, out);
                let mut t = Vec::new();
                self.tail(then, &mut t);
                let mut f = Vec::new();
                self.tail(else_, &mut f);
                out.push(Stmt::If {
                    cond: c,
                    then: t,
                    else_: f,
                });
            }
            ExprKind::Match { scrutinee, arms } => {
                let s = self.expr(scrutinee, out);
                self.match_stmts(s, arms, out, None);
            }
            // The loop `middle::tail_calls` put here. One entry is a plain
            // `while (true)`; more than one is a group merged into this
            // function, and the entry a caller asked for selects whose body
            // runs first.
            ExprKind::Loop { entries } => {
                let body = match entries.as_slice() {
                    [only] => {
                        let mut inner = Vec::new();
                        self.tail(only, &mut inner);
                        inner
                    }
                    many => {
                        let mut cases = Vec::new();
                        for (i, entry) in many.iter().enumerate() {
                            let mut inner = Vec::new();
                            self.tail(entry, &mut inner);
                            // A block, because the cases of a `switch` share
                            // one lexical scope: two entries declaring a local
                            // at the same index would otherwise collide — and
                            // `javascript::rename_scope` clones its map per
                            // case, so the collision would appear only once
                            // names are shortened, in release, with debug
                            // passing.
                            cases.push((Some(Expr::Num(F64(i as f64))), vec![Stmt::Block(inner)]));
                        }
                        vec![Stmt::Switch {
                            disc: Expr::ident(DISPATCH),
                            cases,
                        }]
                    }
                };
                out.push(Stmt::While {
                    cond: Expr::Bool(true),
                    body,
                });
            }
            // A jump back to the top of this function's own loop: rebind and
            // continue. A jump into *another* function's loop is a call, and
            // falls through to the expression form below.
            ExprKind::Continue {
                func: None,
                entry,
                args,
            } => {
                let values = self.exprs(args, out);
                self.rebind(*entry, values, out);
            }
            // `a && f(x)` *is* `f(x)` when `a` holds, so a tail call there was
            // a tail call, and `tail_calls` rewrote it to a `Continue` — which
            // is statements rather than a value. Splitting the operator into a
            // branch is what gives those statements somewhere to go.
            //
            // Only worth doing when the right operand really holds one:
            // otherwise the one-expression form below is shorter and says the
            // same thing.
            ExprKind::And { lhs, rhs } if has_tail_continue(rhs) => {
                let c = self.expr(lhs, out);
                let mut then = Vec::new();
                self.tail(rhs, &mut then);
                out.push(Stmt::If {
                    cond: c,
                    then,
                    else_: vec![Stmt::Return(Some(Expr::Bool(false)))],
                });
            }
            ExprKind::Or { lhs, rhs } if has_tail_continue(rhs) => {
                let c = self.expr(lhs, out);
                let mut else_ = Vec::new();
                self.tail(rhs, &mut else_);
                out.push(Stmt::If {
                    cond: c,
                    then: vec![Stmt::Return(Some(Expr::Bool(true)))],
                    else_,
                });
            }
            _ => {
                let v = self.expr(e, out);
                out.push(Stmt::Return(Some(v)));
            }
        }
    }

    /// Assigns the new arguments and continues. The values are computed into
    /// temporaries first, because an argument may name a parameter the
    /// rebinding is about to overwrite.
    ///
    /// *Whether* to jump is not decided here — `middle::tail_calls` decided it,
    /// and this is handed a `Continue`. What is left is the one thing that is
    /// genuinely a JavaScript question: a parallel move onto named slots, where
    /// a native backend would pass block arguments and need none of it.
    fn rebind(&mut self, entry: usize, values: Vec<Expr>, out: &mut Vec<Stmt>) {
        let targets = self.func.loops.targets.clone();
        let which = self.func.loops.which.clone().map(|w| (w, entry));
        // Rebinding the parameters is a parallel move: every new value is
        // computed from the old ones, and then all the slots change at once.
        // A temporary per parameter is always correct and usually
        // unnecessary.
        //
        // The values are still unevaluated expressions here, so they are
        // reached in written order whatever this does; what varies is *when
        // each slot is written*. A slot may be written as soon as its value
        // has been reached, unless a value still to come reads it — in which
        // case the value waits in a temporary and the write happens once
        // everything has been read.
        //
        // `f(n - 1, acc + n)` then needs one temporary and `f(a, b)` none,
        // where binding every parameter through one needs as many as there are
        // parameters.
        //
        // A parameter whose new value is *itself* does not move at all. Those
        // go first, which also lifts the constraint they would otherwise place
        // on the others: a slot never written cannot be read too late.
        let values: Vec<Option<Expr>> = values
            .into_iter()
            .zip(targets.iter())
            .map(|(v, target)| match &v {
                Expr::Ident(n) if n == target => None,
                _ => Some(v),
            })
            .collect();

        let mut deferred: Vec<(String, Expr)> = Vec::new();
        for (i, target) in targets.iter().enumerate() {
            let Some(Some(v)) = values.get(i).cloned() else {
                continue;
            };
            let read_later = values
                .get(i.saturating_add(1)..)
                .unwrap_or_default()
                .iter()
                .flatten()
                .any(|later| reads_ident(later, target));
            if read_later {
                let t = self.fresh();
                out.push(Stmt::Var {
                    kind: VarKind::Const,
                    name: t.clone(),
                    init: Some(v),
                });
                deferred.push((target.clone(), Expr::ident(t)));
            } else {
                out.push(assign(target, v));
            }
        }
        // Everything parked above, now that every read has happened.
        for (target, v) in deferred {
            out.push(assign(&target, v));
        }
        if let Some((w, index)) = which {
            out.push(assign(&w, Expr::Num(F64(index as f64))));
        }
        out.push(Stmt::Continue);
    }

    fn stmt(&mut self, s: &typed::Stmt, out: &mut Vec<Stmt>) {
        match s {
            typed::Stmt::Let { pattern, value, .. } => {
                let v = self.expr(value, out);
                // The pattern is irrefutable, so no test is needed — only the
                // bindings. `let _ = io.println(ctx, "hi")` binds nothing, and
                // since there are no expression statements it is the only way
                // to perform an effect for its own sake: the value still has
                // to be evaluated.
                self.hoist_or_declarations(pattern, out);
                let mut bound = Vec::new();
                pattern.binds(&mut bound);
                if bound.is_empty() {
                    if !v.is_pure_literal() {
                        out.push(Stmt::Expr(v));
                    }
                } else {
                    // `bind` spells the subject once per name it reaches, so a
                    // destructuring pattern spells it more than once — and a
                    // subject spelled twice is *evaluated* twice. For
                    // `let (a, b) = f(ctx)` that ran `f` once per element, so
                    // an effectful `f` performed its effect twice and the two
                    // halves of one pair came from two different calls
                    // (buri-lang/buri#30). A name is bound to it first, unless
                    // the subject is something a second read cannot observe.
                    //
                    // A pattern that takes the subject apart names pieces of
                    // it, and a piece of a shared value is shared: each name
                    // is marked if the subject is, as a field read out of a
                    // dying parent is (`$fromShared`). Unmarked, a push onto a
                    // piece of a kept tuple wrote through it.
                    let apart = !matches!(pattern.kind, PatKind::Bind { sub: None, .. });
                    let v = if apart && !v.is_duplicable() {
                        let t = self.fresh();
                        out.push(Stmt::Var {
                            kind: VarKind::Const,
                            name: t.clone(),
                            init: Some(v),
                        });
                        Expr::ident(t)
                    } else {
                        v
                    };
                    self.bind(pattern, &v, out);
                    if apart {
                        self.inherit_marks(pattern, &v, out);
                    }
                }
            }
            typed::Stmt::Expr(e) => {
                let v = self.expr(e, out);
                if !v.is_pure_literal() {
                    out.push(Stmt::Expr(v));
                }
            }
        }
    }

    /// Each name `pattern` binds out of `subject` marked if `subject` is
    /// (`$fromShared`): a piece of a shared value is shared. A number or a
    /// string holds nothing a push writes, so it is left alone.
    fn inherit_marks(&mut self, pattern: &typed::Pattern, subject: &Expr, out: &mut Vec<Stmt>) {
        let mut pieces = Vec::new();
        self.bound_paths(pattern, subject, &mut Vec::new(), &mut pieces);
        for (l, ty, path) in pieces {
            if can_be_shared(self.tables, &ty) {
                self.inherit_mark(l, &path, out);
            }
        }
    }

    /// Marks `l` once per value on its path that may be shared, outermost
    /// first: `x` in `(a, Slot(k, x))` is shared if the pair is, and also if
    /// only the `Slot` is.
    fn inherit_mark(&mut self, l: LocalId, path: &[Expr], out: &mut Vec<Stmt>) {
        let name = self.local_name_of(&l);
        for holder in path {
            out.push(Stmt::Expr(Expr::call(
                Expr::ident("$fromShared"),
                vec![holder.clone(), Expr::ident(name.clone())],
            )));
        }
    }

    /// Every name a pattern binds outside an array or `or` pattern, with its
    /// type and each value that holds it, read as [`Self::bind`] reads them:
    /// `at` is the value `pattern` matches, and `path` the values around it.
    fn bound_paths(
        &self,
        pattern: &typed::Pattern,
        at: &Expr,
        path: &mut Vec<Expr>,
        out: &mut Vec<(LocalId, Ty, Vec<Expr>)>,
    ) {
        match &pattern.kind {
            PatKind::Bind { local, sub } => {
                out.push((*local, pattern.ty, path.clone()));
                if let Some(s) = sub {
                    self.bound_paths(s, at, path, out);
                }
            }
            PatKind::Tuple(ps) => {
                path.push(at.clone());
                for (i, p) in ps.iter().enumerate() {
                    let piece = Expr::index(at.clone(), Expr::Num(F64(i as f64)));
                    self.bound_paths(p, &piece, path, out);
                }
                path.pop();
            }
            PatKind::Struct { con, fields } => {
                path.push(at.clone());
                for f in fields {
                    let piece = self.field_of(*con, at, f.index.index());
                    self.bound_paths(&f.pattern, &piece, path, out);
                }
                path.pop();
            }
            PatKind::Variant { fields, .. } => {
                path.push(at.clone());
                let nested = self.option_nesting(&pattern.ty);
                for f in fields {
                    let piece = match nested {
                        Some(nested) => self.option_value(at.clone(), nested),
                        None => {
                            Expr::index(at.clone(), Expr::Num(F64((f.index.index() + 1) as f64)))
                        }
                    };
                    self.bound_paths(&f.pattern, &piece, path, out);
                }
                path.pop();
            }
            _ => {}
        }
    }

    /// The marks an arm's names take where the arm owns what it binds, as a
    /// `let`'s do: [`rc::FuncPlan::inherited`]'s names, out of a scrutinee
    /// the function is done with. A name the arm lends is marked where it is
    /// kept instead.
    ///
    /// `.Some(x)` over an `Option` that is its own payload binds the subject
    /// itself, as a bare name does, and the subject has its mark already.
    fn arm_marks(&mut self, arm: &typed::Arm, subject: &Expr, out: &mut Vec<Stmt>) {
        if self.func.marks.inherited.is_empty() {
            return;
        }
        let mut pattern = &arm.pattern;
        if let PatKind::Variant { fields, .. } = &pattern.kind {
            if let [only] = fields.as_slice() {
                if self.option_nesting(&pattern.ty) == Some(false) {
                    pattern = &only.pattern;
                }
            }
        }
        let itself = match &pattern.kind {
            PatKind::Bind { local, .. } => Some(*local),
            _ => None,
        };
        let mut pieces = Vec::new();
        self.bound_paths(pattern, subject, &mut Vec::new(), &mut pieces);
        for (l, _, path) in pieces {
            if Some(l) != itself && self.func.marks.inherited.contains(&l) {
                self.inherit_mark(l, &path, out);
            }
        }
    }

    /// Field `index` of a struct a pattern takes apart. A `derive Flags`
    /// struct is a number, or a `BigInt` at 64 bits, with field `i` of `n` at
    /// bit `n - 1 - i` (`middle::flags`), so its field is a bit test.
    fn field_of(&self, con: TyConId, subject: &Expr, index: usize) -> Expr {
        let Some(prim) = self.tables.flags_word(con) else {
            return Expr::index(subject.clone(), Expr::Num(F64(index as f64)));
        };
        let n = self.tables.tycon(con).fields().len();
        let shift = n.saturating_sub(1).saturating_sub(index);
        let word = self.tables.prim(prim);
        let mask = self.int_literal(1u128 << shift, false, &word);
        let zero = self.int_literal(0, false, &word);
        Expr::bin(
            BinOp::StrictNe,
            Expr::bin(BinOp::BitAnd, subject.clone(), mask),
            zero,
        )
    }

    /// A `match` in statement position: each arm's body is emitted in tail
    /// position, or assigned to `target` when the match produces a value.
    fn match_stmts(
        &mut self,
        subject: Expr,
        arms: &[typed::Arm],
        out: &mut Vec<Stmt>,
        target: Option<&str>,
    ) {
        // Bind the scrutinee once: it is evaluated before the arms are tried.
        let s = self.fresh();
        out.push(Stmt::Var {
            kind: VarKind::Const,
            name: s.clone(),
            init: Some(subject),
        });
        let subject = Expr::ident(s);

        // What is tested, and in what order, was decided by
        // `middle::decision` before this file saw the arms: they arrive
        // mutually exclusive, with everything an arm still had to look at
        // moved into a match on the field it looks at. All that is left here
        // is to spell them.
        //
        // The spelling is a chain, and that is not this backend declining the
        // table. `javascript::to_switch` turns a chain of literal tests over
        // one discriminant into a `switch` (`javascript.rs:1380-1389`) — after
        // folding, so a match on a value already known folds away instead of
        // becoming a dispatch on a constant; with equal bodies merged, so four
        // variants handled alike are four labels and one body; and only past
        // the arm count where a `switch` prints shorter than an `if`. A switch
        // emitted here would arrive too early for all three. Measured on this
        // corpus, emitting one here cost 4.6% of the generated bytes.
        let guarded = arms.iter().any(|a| a.guard.is_some());
        if !guarded {
            let mut chain: Vec<Stmt> = Vec::new();
            self.arm_chain(&subject, arms, 0, &mut chain, target);
            out.extend(chain);
            return;
        }

        // With guards, an arm that matches may still fall through to the next,
        // so the arms are a sequence of `if`s rather than a chain, and each
        // taken arm has to leave the sequence.
        //
        // In tail position every arm already does: `tail` ends in a `return`,
        // a `throw` or the `continue` of a tail call. So the arms are a plain
        // block, and that `continue` reaches the function's own loop. Inside a
        // `while (true)` of the match's own, it went back to the top of the
        // match instead, with the parameters rebound and the scrutinee above
        // still the first call's, and ran forever (buri-lang/buri#249).
        //
        // A match that produces a value assigns `target` and `break`s out of a
        // loop of its own. No `continue` can be in there: a tail call is only
        // ever in tail position, which an arm assigning a value is not, and
        // `expr` spells a `Continue` that reaches it as `$abort`.
        let mut body: Vec<Stmt> = Vec::new();
        for arm in arms {
            self.hoist_or_declarations(&arm.pattern, &mut body);
            let mut inner: Vec<Stmt> = Vec::new();
            self.bind(&arm.pattern, &subject, &mut inner);
            self.arm_marks(arm, &subject, &mut inner);
            let mut taken: Vec<Stmt> = Vec::new();
            self.arm_body(arm, &mut taken, target);
            if target.is_some() {
                taken.push(Stmt::Break);
            }
            match &arm.guard {
                Some(g) => {
                    let mut gout = Vec::new();
                    let gv = self.expr(g, &mut gout);
                    inner.extend(gout);
                    inner.push(Stmt::If {
                        cond: gv,
                        then: taken,
                        else_: Vec::new(),
                    });
                }
                None => inner.extend(taken),
            }
            match self.test(&arm.pattern, &subject) {
                Some(cond) => body.push(Stmt::If {
                    cond,
                    then: inner,
                    else_: Vec::new(),
                }),
                None => body.extend(inner),
            }
        }
        body.push(Stmt::Expr(Expr::call(
            Expr::ident("$abort"),
            vec![Expr::Str("no arm matched".into())],
        )));
        match target {
            None => out.push(Stmt::Block(body)),
            Some(_) => out.push(Stmt::While {
                cond: Expr::Bool(true),
                body,
            }),
        }
    }

    /// The arms, in the order they arrived, as an `if`/`else` chain.
    ///
    /// This used to be the strategy — the reason a six-variant enum performed
    /// six comparisons to reach its sixth arm. It is not one any more:
    /// `middle::decision` groups the arms, hoists the test they share, and puts
    /// the fallback last, and this walks what it produced. A match that pass
    /// declined comes through here too, unchanged, which is exactly what
    /// declining is for.
    fn arm_chain(
        &mut self,
        subject: &Expr,
        arms: &[typed::Arm],
        i: usize,
        out: &mut Vec<Stmt>,
        target: Option<&str>,
    ) {
        let Some(arm) = arms.get(i) else {
            // Exhaustiveness is checked, so this is unreachable — but an
            // abort here is cheaper than a silently wrong value if it ever is
            // not. There is no way to write this in the source language: it is
            // the backend's own belt to the checker's braces.
            out.push(Stmt::Expr(Expr::call(
                Expr::ident("$abort"),
                vec![Expr::Str("no arm matched".into())],
            )));
            return;
        };
        self.hoist_or_declarations(&arm.pattern, out);
        let mut body = Vec::new();
        self.bind(&arm.pattern, subject, &mut body);
        self.arm_marks(arm, subject, &mut body);
        self.arm_body(arm, &mut body, target);

        // The last arm of an exhaustive match is the one that runs when no
        // earlier one did, so testing it is asking a question whose answer is
        // already known. `exhaustiveness.rs` proves exhaustiveness at compile
        // time, and a release build takes that proof at its word; a debug build
        // keeps the test and the abort behind it, which is why this is a
        // profile decision and stayed here when the rest of the strategy left.
        //
        // *Which* arm is the fallback is not decided here any more —
        // `middle::decision` is what puts it last, and what guarantees that the
        // arms before it are mutually exclusive so that "last" means "when
        // nothing else matched" rather than "written last".
        //
        // An or-pattern is the exception: which alternative matched is decided
        // by running the test, and the test is where the alternative's
        // bindings are assigned — so dropping it would leave the body reading
        // names nothing ever wrote.
        let last =
            !self.defensive_aborts && i + 1 == arms.len() && !Self::test_assigns(&arm.pattern);
        match self.test(&arm.pattern, subject) {
            // The last arm, or an irrefutable one, needs no test.
            _ if last => out.extend(body),
            None => out.extend(body),
            Some(cond) => {
                let mut else_ = Vec::new();
                self.arm_chain(subject, arms, i + 1, &mut else_, target);
                out.push(Stmt::If {
                    cond,
                    then: body,
                    else_,
                });
            }
        }
    }

    fn arm_body(&mut self, arm: &typed::Arm, out: &mut Vec<Stmt>, target: Option<&str>) {
        match target {
            None => self.tail(&arm.body, out),
            Some(name) => {
                let v = self.expr(&arm.body, out);
                out.push(Stmt::Expr(Expr::Assign {
                    target: Box::new(Expr::ident(name.to_string())),
                    value: Box::new(v),
                }));
            }
        }
    }

    // -----------------------------------------------------------------------
    // Patterns
    // -----------------------------------------------------------------------

    /// The condition under which `pattern` matches `subject`, or `None` when
    /// it always does.
    fn test(&mut self, pattern: &typed::Pattern, subject: &Expr) -> Option<Expr> {
        match &pattern.kind {
            // A number literal is poison by here, as at `Error`: `monomorphize`
            // makes each one it can a `Number`.
            PatKind::Wild
            | PatKind::Unit
            | PatKind::Error
            | PatKind::Int(..)
            | PatKind::Float(_) => None,
            PatKind::Bind { sub, .. } => sub.as_ref().and_then(|s| self.test(s, subject)),
            PatKind::Bool(b) => Some(if *b {
                subject.clone()
            } else {
                Expr::un(UnOp::Not, subject.clone())
            }),
            PatKind::Number {
                value: typed::NumberLit::Int(v, neg),
                ..
            } => {
                let lit = self.int_literal(v.get(), *neg, &pattern.ty);
                Some(Expr::bin(BinOp::StrictEq, subject.clone(), lit))
            }
            // `===` and not `float_eq`: the grammar has no `NaN` literal, so
            // the right operand is never one, and the extra test SPEC 7.2 asks
            // for could only ever answer false here. A `NaN` subject fails this
            // test on every backend, which is `float_eq` at a non-`NaN`
            // literal.
            PatKind::Number {
                value: typed::NumberLit::Float(v),
                ..
            } => Some(Expr::bin(
                BinOp::StrictEq,
                subject.clone(),
                Expr::Num(F64(*v)),
            )),
            PatKind::Str(s) => Some(Expr::bin(
                BinOp::StrictEq,
                subject.clone(),
                Expr::Str(s.to_string()),
            )),
            PatKind::Char(c) => Some(Expr::bin(
                BinOp::StrictEq,
                subject.clone(),
                Expr::Str(c.to_string()),
            )),
            PatKind::Tuple(ps) => self.all_tests(
                ps.iter()
                    .enumerate()
                    .filter(|(_, p)| tested(p))
                    .map(|(i, p)| (p, Expr::index(subject.clone(), Expr::Num(F64(i as f64))))),
            ),
            PatKind::Struct { con, fields } => {
                let parts: Vec<(&typed::Pattern, Expr)> = fields
                    .iter()
                    .filter(|f| tested(&f.pattern))
                    .map(|f| (&f.pattern, self.field_of(*con, subject, f.index.index())))
                    .collect();
                self.all_tests(parts.into_iter())
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                if let Some(nested) = self.option_nesting(&pattern.ty) {
                    // `Some` is anything but absence; `None` is absence.
                    let present = Expr::bin(
                        if *variant == VariantId::NONE {
                            BinOp::StrictEq
                        } else {
                            BinOp::StrictNe
                        },
                        subject.clone(),
                        Expr::Undefined,
                    );
                    if *variant == VariantId::NONE {
                        return Some(present);
                    }
                    let inner = self.option_value(subject.clone(), nested);
                    return match self.all_tests(
                        fields
                            .iter()
                            .filter(|f| tested(&f.pattern))
                            .map(|f| (&f.pattern, inner.clone())),
                    ) {
                        Some(t) => Some(Expr::bin(BinOp::And, present, t)),
                        None => Some(present),
                    };
                }
                let flat = self.payloadless(*con);
                let tag = if flat {
                    subject.clone()
                } else {
                    Expr::index(subject.clone(), Expr::Num(F64(0.0)))
                };
                let mut cond =
                    Expr::bin(BinOp::StrictEq, tag, Expr::Num(F64(variant.index() as f64)));
                // A single-variant enum needs no tag test.
                if self.tables.tycon(*con).variants().len() == 1 {
                    return self.all_tests(fields.iter().filter(|f| tested(&f.pattern)).map(|f| {
                        (
                            &f.pattern,
                            Expr::index(
                                subject.clone(),
                                Expr::Num(F64((f.index.index() + 1) as f64)),
                            ),
                        )
                    }));
                }
                if let Some(inner) =
                    self.all_tests(fields.iter().filter(|f| tested(&f.pattern)).map(|f| {
                        (
                            &f.pattern,
                            Expr::index(
                                subject.clone(),
                                Expr::Num(F64((f.index.index() + 1) as f64)),
                            ),
                        )
                    }))
                {
                    cond = Expr::bin(BinOp::And, cond, inner);
                }
                Some(cond)
            }
            PatKind::Array { elems, rest, .. } => {
                let len = Expr::member(subject.clone(), "length");
                let mut cond = if rest.is_open() {
                    Expr::bin(BinOp::Ge, len, Expr::Num(F64(elems.len() as f64)))
                } else {
                    Expr::bin(BinOp::StrictEq, len, Expr::Num(F64(elems.len() as f64)))
                };
                if let Some(inner) = self.all_tests(
                    elems
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| tested(p))
                        .map(|(i, p)| (p, Expr::index(subject.clone(), Expr::Num(F64(i as f64))))),
                ) {
                    cond = Expr::bin(BinOp::And, cond, inner);
                }
                Some(cond)
            }
            PatKind::Or(alts) => {
                // Alternatives bind identical names, so the assignments are
                // folded into the test and the winning alternative's run.
                let mut cond: Option<Expr> = None;
                for alt in alts {
                    let mut binds = Vec::new();
                    self.bind_assignments(alt, subject, &mut binds);
                    let t = self.test(alt, subject);
                    let branch = match (t, binds.is_empty()) {
                        (None, true) => return None,
                        (None, false) => {
                            let mut seq = binds;
                            seq.push(Expr::Bool(true));
                            Expr::Seq(seq)
                        }
                        (Some(t), true) => t,
                        (Some(t), false) => {
                            let mut seq = binds;
                            seq.push(Expr::Bool(true));
                            Expr::bin(BinOp::And, t, Expr::Seq(seq))
                        }
                    };
                    cond = Some(match cond {
                        None => branch,
                        Some(prev) => Expr::bin(BinOp::Or, prev, branch),
                    });
                }
                cond
            }
        }
    }

    fn all_tests<'p>(
        &mut self,
        parts: impl Iterator<Item = (&'p typed::Pattern, Expr)>,
    ) -> Option<Expr> {
        let mut acc: Option<Expr> = None;
        for (p, subject) in parts {
            if let Some(t) = self.test(p, &subject) {
                acc = Some(match acc {
                    None => t,
                    Some(prev) => Expr::bin(BinOp::And, prev, t),
                });
            }
        }
        acc
    }

    /// Emits `const` declarations for everything a pattern binds.
    fn bind(&mut self, pattern: &typed::Pattern, subject: &Expr, out: &mut Vec<Stmt>) {
        match &pattern.kind {
            PatKind::Bind { local, sub } => {
                let name = self.local_name_of(local);
                out.push(Stmt::Var {
                    kind: VarKind::Const,
                    name,
                    init: Some(subject.clone()),
                });
                if let Some(s) = sub {
                    self.bind(s, subject, out);
                }
            }
            PatKind::Tuple(ps) => {
                for (i, p) in ps.iter().enumerate().filter(|(_, p)| binds(p)) {
                    self.bind(
                        p,
                        &Expr::index(subject.clone(), Expr::Num(F64(i as f64))),
                        out,
                    );
                }
            }
            PatKind::Struct { con, fields } => {
                for f in fields.iter().filter(|f| binds(&f.pattern)) {
                    let field = self.field_of(*con, subject, f.index.index());
                    self.bind(&f.pattern, &field, out);
                }
            }
            PatKind::Variant { fields, .. } => {
                if let Some(nested) = self.option_nesting(&pattern.ty) {
                    let inner = self.option_value(subject.clone(), nested);
                    for f in fields {
                        self.bind(&f.pattern, &inner, out);
                    }
                    return;
                }
                for f in fields.iter().filter(|f| binds(&f.pattern)) {
                    self.bind(
                        &f.pattern,
                        &Expr::index(
                            subject.clone(),
                            Expr::Num(F64((f.index.index() + 1) as f64)),
                        ),
                        out,
                    );
                }
            }
            PatKind::Array { elems, rest, .. } => {
                for (i, p) in elems.iter().enumerate().filter(|(_, p)| binds(p)) {
                    self.bind(
                        p,
                        &Expr::index(subject.clone(), Expr::Num(F64(i as f64))),
                        out,
                    );
                }
                if let typed::ArrayRest::Bound(local) = rest {
                    let name = self.local_name_of(local);
                    out.push(Stmt::Var {
                        kind: VarKind::Const,
                        name,
                        init: Some(Expr::call(
                            Expr::member(subject.clone(), "slice"),
                            vec![Expr::Num(F64(elems.len() as f64))],
                        )),
                    });
                }
            }
            // An or-pattern's bindings are assigned inside its test, so they
            // are declared by `hoist_or_declarations` before the `if` rather
            // than here — a declaration in the body would come after the
            // assignment and shadow it.
            PatKind::Or(_) => {}
            _ => {}
        }
    }

    /// Declares, in the statement list that will hold the `if`, every local an
    /// or-pattern anywhere in this pattern binds. The test assigns them as it
    /// decides which alternative matched, so they must already exist.
    fn hoist_or_declarations(&mut self, pattern: &typed::Pattern, out: &mut Vec<Stmt>) {
        match &pattern.kind {
            // The first alternative's locals, which every alternative binds.
            PatKind::Or(_) => {
                let mut declared = Vec::new();
                pattern.binds(&mut declared);
                for local in declared {
                    let name = self.local_name_of(&local);
                    out.push(Stmt::Var {
                        kind: VarKind::Let,
                        name,
                        init: None,
                    });
                }
            }
            PatKind::Bind { sub: Some(s), .. } => self.hoist_or_declarations(s, out),
            PatKind::Tuple(ps) => {
                for p in ps {
                    self.hoist_or_declarations(p, out);
                }
            }
            PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
                for f in fields {
                    self.hoist_or_declarations(&f.pattern, out);
                }
            }
            PatKind::Array { elems, .. } => {
                for p in elems {
                    self.hoist_or_declarations(p, out);
                }
            }
            _ => {}
        }
    }

    /// Whether this pattern's test writes the bindings the body reads.
    ///
    /// Only an or-pattern does: the alternative that matched is the one that
    /// assigns, so its test is not a question whose answer can be assumed even
    /// when exhaustiveness says it is.
    fn test_assigns(pattern: &typed::Pattern) -> bool {
        match &pattern.kind {
            PatKind::Or(_) => {
                let mut bound = Vec::new();
                pattern.binds(&mut bound);
                !bound.is_empty()
            }
            PatKind::Bind { sub: Some(s), .. } => Self::test_assigns(s),
            PatKind::Tuple(ps) => ps.iter().any(Self::test_assigns),
            PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
                fields.iter().any(|f| Self::test_assigns(&f.pattern))
            }
            PatKind::Array { elems, .. } => elems.iter().any(Self::test_assigns),
            _ => false,
        }
    }

    /// The assignment form, for bindings inside an or-pattern's test.
    fn bind_assignments(&mut self, pattern: &typed::Pattern, subject: &Expr, out: &mut Vec<Expr>) {
        match &pattern.kind {
            PatKind::Bind { local, sub } => {
                let name = self.local_name_of(local);
                out.push(Expr::Assign {
                    target: Box::new(Expr::ident(name)),
                    value: Box::new(subject.clone()),
                });
                if let Some(s) = sub {
                    self.bind_assignments(s, subject, out);
                }
            }
            PatKind::Tuple(ps) => {
                for (i, p) in ps.iter().enumerate().filter(|(_, p)| binds(p)) {
                    self.bind_assignments(
                        p,
                        &Expr::index(subject.clone(), Expr::Num(F64(i as f64))),
                        out,
                    );
                }
            }
            PatKind::Struct { con, fields } => {
                for f in fields.iter().filter(|f| binds(&f.pattern)) {
                    let field = self.field_of(*con, subject, f.index.index());
                    self.bind_assignments(&f.pattern, &field, out);
                }
            }
            PatKind::Variant { fields, .. } => {
                if let Some(nested) = self.option_nesting(&pattern.ty) {
                    let inner = self.option_value(subject.clone(), nested);
                    for f in fields {
                        self.bind_assignments(&f.pattern, &inner, out);
                    }
                    return;
                }
                for f in fields.iter().filter(|f| binds(&f.pattern)) {
                    self.bind_assignments(
                        &f.pattern,
                        &Expr::index(
                            subject.clone(),
                            Expr::Num(F64((f.index.index() + 1) as f64)),
                        ),
                        out,
                    );
                }
            }
            PatKind::Array { elems, rest, .. } => {
                for (i, p) in elems.iter().enumerate().filter(|(_, p)| binds(p)) {
                    self.bind_assignments(
                        p,
                        &Expr::index(subject.clone(), Expr::Num(F64(i as f64))),
                        out,
                    );
                }
                if let typed::ArrayRest::Bound(local) = rest {
                    let name = self.local_name_of(local);
                    out.push(Expr::Assign {
                        target: Box::new(Expr::ident(name)),
                        value: Box::new(Expr::call(
                            Expr::member(subject.clone(), "slice"),
                            vec![Expr::Num(F64(elems.len() as f64))],
                        )),
                    });
                }
            }
            // A nested or-pattern's own alternatives are handled by its test.
            _ => {}
        }
    }

    /// How an `Option` value is spelled, given the whole `Option<T>` type.
    ///
    /// `None` is `undefined` and `Some(x)` is `x`. Absence is the only thing
    /// in the value representation that is ever `undefined` (runtime.js), so
    /// the two are told apart by that alone — no tag, and no array to build.
    ///
    /// A nested `Option<Option<U>>` is the one case where they collide, since
    /// `Some(None)` would be `undefined` too. There the payload is wrapped, by
    /// `$some` going in and `$val` coming out.
    fn option_nesting(&self, ty: &Ty) -> Option<bool> {
        let payload = self.tables.option_payload(ty)?;
        Some(self.tables.is_option_ty(payload))
    }

    /// The payload of a `Some`, read out of the value that *is* the payload.
    fn option_value(&self, subject: Expr, nested: bool) -> Expr {
        if nested {
            Expr::call(Expr::ident("$val"), vec![subject])
        } else {
            subject
        }
    }

    fn payloadless(&self, con: crate::compiler::semantics::types::TyConId) -> bool {
        match &self.tables.tycon(con).def {
            TyDef::Enum { variants } => variants.iter().all(|v| v.fields.is_empty()),
            _ => false,
        }
    }

    // -----------------------------------------------------------------------
    // Expression position
    // -----------------------------------------------------------------------

    /// One expression, with its sharing marks around it.
    ///
    /// The marks are a wrapper rather than a case inside the emitter because
    /// they apply to *whatever* the node produced: a projection, a local read
    /// and a capture all reach the same two lines.
    fn expr(&mut self, e: &typed::Expr, out: &mut Vec<Stmt>) -> Expr {
        self.mark_locals(e, out);
        let value = self.emit(e, out);
        self.mark_value(e, value)
    }

    /// The locals this node marks before it runs: a lambda's captures, and an
    /// arm's payload bindings.
    fn mark_locals(&mut self, e: &typed::Expr, out: &mut Vec<Stmt>) {
        // Only a node with locals to mark is remembered: most nodes have none,
        // and remembering every node visited was a set insert each.
        let key = node_key(e);
        let marks = &mut self.func.marks;
        let Some(locals) = marks.locals.get(&key) else {
            return;
        };
        crate::profile::work(crate::profile::Work::JsNodesRememberedAsMarked, 1);
        if !marks.done.insert(key) {
            return;
        }
        let locals = locals.clone();
        for l in locals {
            let name = self.local_name_of(&l);
            out.push(Stmt::Expr(Expr::call(
                Expr::ident("$share"),
                vec![Expr::ident(name)],
            )));
        }
    }

    /// The mark on the value this node produced, where it has one.
    fn mark_value(&mut self, e: &typed::Expr, value: Expr) -> Expr {
        let Some(parent) = self.func.marks.value.get(&node_key(e)).copied() else {
            return value;
        };
        match parent {
            None => Expr::call(Expr::ident("$share"), vec![value]),
            Some(l) => {
                let name = self.local_name_of(&l);
                let from_shared =
                    |value| Expr::call(Expr::ident("$fromShared"), vec![Expr::ident(name), value]);
                match value {
                    // A field read out of a named value, which is the
                    // parent's: the parent spelled once.
                    Expr::Index { obj, index } => match *obj {
                        Expr::Ident(n) => {
                            Expr::call(Expr::ident("$pieceOf"), vec![Expr::Ident(n), *index])
                        }
                        obj => from_shared(Expr::Index {
                            obj: Box::new(obj),
                            index,
                        }),
                    },
                    value => from_shared(value),
                }
            }
        }
    }

    fn emit(&mut self, e: &typed::Expr, out: &mut Vec<Stmt>) -> Expr {
        match &e.kind {
            ExprKind::Int(v, neg) => self.int_literal(v.get(), *neg, &e.ty),
            ExprKind::Float(v) => {
                // A literal takes its type from context, so an `F32` one is
                // stored as the binary32 value it denotes.
                match self.tables.as_prim(&e.ty) {
                    Some(Prim::F32) => Expr::Num(F64(*v as f32 as f64)),
                    _ => Expr::Num(F64(*v)),
                }
            }
            ExprKind::Str(s) => Expr::Str(s.to_string()),
            ExprKind::Char(c) => Expr::Str(c.to_string()),
            ExprKind::Bool(b) => Expr::Bool(*b),
            ExprKind::Unit => Expr::Num(F64(0.0)),
            ExprKind::Local(l) => Expr::ident(self.local_name_of(l)),
            ExprKind::Const(_) => Expr::Num(F64(0.0)),
            // A callee still naming a declaration means monomorphization did
            // not run over this tree.
            ExprKind::CallFn { .. } | ExprKind::FnRef(_) => self.abort_unmonomorphized(),
            ExprKind::FuncRef(f) => Expr::ident(self.symbol(*f)),
            ExprKind::CallFunc { func: idx, args } => {
                let at = self.call_of(*idx, args);
                let mut args = self.exprs(args, out);
                if matches!(
                    &self.program.funcs.get(*idx).kind,
                    FuncKind::Intrinsic(k) if k == "list.at"
                ) && self.program.verified.unchecked_at.contains(&e.span)
                {
                    let idx_expr = args.pop().unwrap_or(Expr::Num(F64(0.0)));
                    let xs_expr = args.pop().unwrap_or(Expr::Num(F64(0.0)));
                    return Expr::index(xs_expr, Expr::call(Expr::ident("Number"), vec![idx_expr]));
                }
                let call = match self.inline_intrinsic(*idx, at.parks, &mut args) {
                    // An inlined intrinsic is the same callee spelled at the
                    // call site, so it is awaited on the same answer.
                    Some(x) => x,
                    None => Expr::call(Expr::ident(self.callee_symbol(*idx, at)), args),
                };
                if at.parks {
                    Expr::awaited(call)
                } else {
                    call
                }
            }
            // Awaited when the value this callee position can hold may park.
            // There is no name to look the answer up under, so
            // [`Parking`] asks the callee's *type* first — a function
            // value that takes no capability cannot wait — and follows the
            // function values themselves where the type leaves it open.
            ExprKind::CallValue { callee, args } => {
                let parks = self.value_parks(callee);
                let c = self.expr(callee, out);
                let args = self.exprs(args, out);
                let call = Expr::call(c, args);
                if parks {
                    Expr::awaited(call)
                } else {
                    call
                }
            }
            ExprKind::CallTrait { .. } => Expr::Num(F64(0.0)),
            ExprKind::StructLit { fields, .. } => {
                let a = self.exprs(fields, out);
                self.intern(a)
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                // A functional update names the fields it changes; the type
                // says what the rest are. So the result is written out in
                // full, reading the untouched fields from the base — no copy,
                // no mutation, and one expression rather than a statement per
                // field.
                //
                // `..base` is evaluated first and once, whether or not any
                // field survives it, because the source says so.
                //
                // A field carried over is a field read out of the base, and a
                // second reference to it if the base is still held: it is
                // marked as such (`$fromShared`), or a push onto the copy's
                // list wrote through the original's. A number or a string
                // holds nothing a push writes.
                let b = self.expr(base, out);
                let carried: Dense<FieldId, bool> = field_types(self.tables, &e.ty)
                    .iter()
                    .map(|ty| can_be_shared(self.tables, ty))
                    .collect();
                let carries = |i: FieldId| *carried.get(i) && !updates.iter().any(|(j, _)| *j == i);
                let name = self.fresh();
                out.push(Stmt::Var {
                    kind: VarKind::Const,
                    name: name.clone(),
                    init: Some(b),
                });
                let read_base = || Expr::ident(name.clone());
                let field = |i: FieldId| Expr::Num(F64(i.index() as f64));
                let read = |i: FieldId| Expr::index(read_base(), field(i));
                let shared =
                    |i: FieldId| Expr::call(Expr::ident("$pieceOf"), vec![read_base(), field(i)]);

                // Past a certain width, naming every field costs more than a
                // bulk copy does, in output and in work — so a wide struct is
                // still copied and patched.
                if carried.len() > MAX_SPELLED_UPDATE {
                    for i in carried.ids().filter(|i| carries(*i)) {
                        out.push(Stmt::Expr(shared(i)));
                    }
                    let copy = self.fresh();
                    out.push(Stmt::Var {
                        kind: VarKind::Const,
                        name: copy.clone(),
                        init: Some(Expr::call(Expr::member(read_base(), "slice"), vec![])),
                    });
                    for (i, v) in updates {
                        let value = self.expr(v, out);
                        out.push(Stmt::Expr(Expr::Assign {
                            target: Box::new(Expr::index(
                                Expr::ident(copy.clone()),
                                Expr::Num(F64(i.index() as f64)),
                            )),
                            value: Box::new(value),
                        }));
                    }
                    return Expr::ident(copy);
                }

                // Left to right over the fields, so a replacement expression
                // runs in field order rather than in the order it was written
                // — which is what `StructLit` does, and what the update is
                // shorthand for.
                let mut fields: Vec<Expr> = Vec::with_capacity(carried.len());
                for i in carried.ids() {
                    match updates.iter().find(|(j, _)| *j == i) {
                        Some((_, v)) => {
                            let value = self.expr(v, out);
                            fields.push(value);
                        }
                        None if carries(i) => fields.push(shared(i)),
                        None => fields.push(read(i)),
                    }
                }
                Expr::Array(fields)
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                if let Some(nested) = self.option_nesting(&e.ty) {
                    // `None` is declared with no field and `Some` with one, so
                    // the checker gives `None` no argument and `Some` its one.
                    let Some(arg) = args.first() else {
                        return Expr::Undefined;
                    };
                    let v = self.expr(arg, out);
                    return if nested {
                        Expr::call(Expr::ident("$some"), vec![v])
                    } else {
                        v
                    };
                }
                if self.payloadless(*con) {
                    Expr::Num(F64(variant.index() as f64))
                } else {
                    let mut items = vec![Expr::Num(F64(variant.index() as f64))];
                    items.extend(self.exprs(args, out));
                    self.intern(items)
                }
            }
            ExprKind::Tuple(xs) | ExprKind::Array { elems: xs, .. } => {
                let a = self.exprs(xs, out);
                self.intern(a)
            }
            ExprKind::Field { base, index } | ExprKind::TupleIndex { base, index } => {
                let b = self.expr(base, out);
                Expr::index(b, Expr::Num(F64(index.index() as f64)))
            }
            ExprKind::Index { base, index, .. } => {
                let b = self.expr(base, out);
                let i = self.expr(index, out);
                // `xs[i]` is an `Option<T>`; `$list_getFlat` when `T` is
                // not an `Option` too, as `list.get` is.
                let get = if self.option_nesting(&e.ty) == Some(false) {
                    "$list_getFlat"
                } else {
                    "$list_get"
                };
                Expr::call(Expr::ident(get), vec![b, i])
            }
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.stmt(s, out);
                }
                match tail {
                    Some(t) => self.expr(t, out),
                    None => Expr::Num(F64(0.0)),
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let c = self.expr(cond, out);
                // A ternary where both branches are expressions; otherwise a
                // temporary, because hoisting work out of a branch would run
                // it when the branch is not taken.
                let mut t_stmts = Vec::new();
                let t = self.expr(then, &mut t_stmts);
                let mut f_stmts = Vec::new();
                let f = self.expr(else_, &mut f_stmts);
                if t_stmts.is_empty() && f_stmts.is_empty() {
                    return Expr::cond(c, t, f);
                }
                let name = self.fresh();
                out.push(Stmt::Var {
                    kind: VarKind::Let,
                    name: name.clone(),
                    init: None,
                });
                t_stmts.push(assign(&name, t));
                f_stmts.push(assign(&name, f));
                out.push(Stmt::If {
                    cond: c,
                    then: t_stmts,
                    else_: f_stmts,
                });
                Expr::ident(name)
            }
            ExprKind::Match { scrutinee, arms } => {
                let s = self.expr(scrutinee, out);
                let name = self.fresh();
                out.push(Stmt::Var {
                    kind: VarKind::Let,
                    name: name.clone(),
                    init: None,
                });
                let mut body = Vec::new();
                self.match_stmts(s, arms, &mut body, Some(&name));
                out.extend(body);
                Expr::ident(name)
            }
            // A lambda is not a `Program::funcs` slot on this branch — it is
            // an arrow printed where it stands — so it has no row in the
            // parkability column, and the emitted body is asked instead:
            // `async` exactly when an `await` landed in it.
            //
            // The function *holding* the lambda is not made `async` by it:
            // building an arrow runs none of its body, and `Parking`'s walk
            // stops at a lambda for that reason (buri-lang/buri#325). An
            // arrow printed `async` is a promise handed to whoever calls it —
            // see [`Parking`] for why no program in this tree builds one the
            // runtime then calls.
            ExprKind::Lambda { params, body, .. } => {
                let names: Vec<String> = params.iter().map(|p| self.local_name_of(p)).collect();
                let mut inner = Vec::new();
                self.tail(body, &mut inner);
                let is_async = javascript::has_await(&inner);
                Expr::ArrowBlock {
                    params: names,
                    body: inner,
                    is_async,
                }
            }
            // Entering the function a mutually tail-recursive group was merged
            // into: an ordinary call, plus the entry, which is what the
            // dispatch parameter of `middle::tail_calls` is here.
            ExprKind::Continue {
                func: Some(target),
                entry,
                args,
            } => {
                let at = self.call_of(*target, args);
                let args = std::iter::once(Expr::Num(F64(*entry as f64)))
                    .chain(self.exprs(args, out))
                    .collect();
                let call = Expr::call(Expr::ident(self.callee_symbol(*target, at)), args);
                if at.parks {
                    Expr::awaited(call)
                } else {
                    call
                }
            }
            // A jump back to the top of a loop is statements, and `tail` is
            // the only place they can go; a loop is a whole function body, and
            // nothing nests one in an expression. A `Closure` is
            // `middle::closures`, which is on the native branch and never runs
            // before this backend — an arrow function closing over its scope is
            // what the engine wants, so JavaScript is handed the tree with its
            // lambdas still lambdas (`middle::mod.rs`). All three are reachable
            // only from a tree assembled by hand.
            ExprKind::Loop { .. }
            | ExprKind::Continue { func: None, .. }
            | ExprKind::Closure { .. } => Expr::call(
                Expr::ident("$abort"),
                vec![Expr::Str(
                    "a middle-end node reached the JavaScript backend".to_string(),
                )],
            ),
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                let is_and = matches!(e.kind, ExprKind::And { .. });
                let l = self.expr(lhs, out);
                let mut r_stmts = Vec::new();
                let r = self.expr(rhs, &mut r_stmts);
                if r_stmts.is_empty() {
                    return Expr::bin(if is_and { BinOp::And } else { BinOp::Or }, l, r);
                }
                let name = self.fresh();
                out.push(Stmt::Var {
                    kind: VarKind::Let,
                    name: name.clone(),
                    init: Some(l),
                });
                r_stmts.push(assign(&name, r));
                let cond = if is_and {
                    Expr::ident(name.clone())
                } else {
                    Expr::un(UnOp::Not, Expr::ident(name.clone()))
                };
                out.push(Stmt::If {
                    cond,
                    then: r_stmts,
                    else_: Vec::new(),
                });
                Expr::ident(name)
            }
            ExprKind::Forall(_) => Expr::Bool(true),
            ExprKind::Try { base, .. } => {
                // `?` is the only early exit in the language. `.Err(e)` and
                // `.None` are both the value itself, so the failure case
                // returns what it matched.
                let b = self.expr(base, out);
                if let Some(nested) = self.option_nesting(&base.ty) {
                    let name = self.fresh();
                    out.push(Stmt::Var {
                        kind: VarKind::Const,
                        name: name.clone(),
                        init: Some(b),
                    });
                    out.push(Stmt::If {
                        cond: Expr::bin(
                            BinOp::StrictEq,
                            Expr::ident(name.clone()),
                            Expr::Undefined,
                        ),
                        then: vec![Stmt::Return(Some(Expr::Undefined))],
                        else_: Vec::new(),
                    });
                    return self.option_value(Expr::ident(name), nested);
                }
                let name = self.fresh();
                out.push(Stmt::Var {
                    kind: VarKind::Const,
                    name: name.clone(),
                    init: Some(b),
                });
                out.push(Stmt::If {
                    cond: Expr::bin(
                        BinOp::StrictNe,
                        Expr::index(Expr::ident(name.clone()), Expr::Num(F64(0.0))),
                        Expr::Num(F64(0.0)),
                    ),
                    then: vec![Stmt::Return(Some(Expr::ident(name.clone())))],
                    else_: Vec::new(),
                });
                Expr::index(Expr::ident(name), Expr::Num(F64(1.0)))
            }
            ExprKind::Prim { op, prim, args } => {
                let [a, b] = &**args;
                let mut first = [self.expr(a, out)];
                let b = self.after(&mut first, b, out);
                let [a] = first;
                self.prim_op(*op, *prim, [a, b], Some(e.span))
            }
            ExprKind::Unary { op, prim, arg } => {
                let a = self.expr(arg, out);
                self.prim_unary(*op, prim.prim(), a, Some(e.span))
            }
            ExprKind::Template { parts } => {
                // Every part is rendered to a string from its static type, so
                // the whole interpolation is a concatenation: no array to
                // allocate and nothing for the runtime to walk. `$fmt` takes a
                // string as readily as the parts, which is what lets this be a
                // choice made here rather than a change to every consumer.
                let mut items = Vec::new();
                for p in parts {
                    match p {
                        typed::TemplatePart::Text(t) => items.push(Expr::Str(t.to_string())),
                        typed::TemplatePart::Hole(h)
                        | typed::TemplatePart::Shown { value: h, .. } => {
                            let v = self.expr(h, out);
                            items.push(self.render_hole(v, &h.ty));
                        }
                    }
                }
                let mut it = items.into_iter();
                // An interpolation with no parts at all is the empty string.
                let first = it.next().unwrap_or(Expr::Str(String::new()));
                // `Expr::bin` merges adjacent literals, so a template with no
                // holes collapses to one string here.
                it.fold(first, |acc, x| Expr::bin(BinOp::Add, acc, x))
            }
            ExprKind::CtxLit { bindings, .. } => {
                // A context is a live effect handle and the runtime writes
                // through one, so neither it nor anything built inside it may
                // be shared with another occurrence.
                let items = self.inside_context(|g| {
                    bindings
                        .iter()
                        .map(|(_, v)| g.expr(v, out))
                        .collect::<Vec<Expr>>()
                });
                Expr::Array(items)
            }
            ExprKind::CtxGet { base, field, .. } => {
                let b = self.expr(base, out);
                Expr::index(b, Expr::Num(F64(field.index() as f64)))
            }
            ExprKind::CtxCall { .. } => Expr::Num(F64(0.0)),
            // `core/lazy`. The argument is the function the chunk holds and it
            // is deliberately *not* emitted: naming it here is what would keep
            // it in this file. The chunk exports it under the same symbol, so
            // fetching the module and reading the property off it is the whole
            // of the crossing.
            ExprKind::Intrinsic { name, args, .. }
                if crate::compiler::backend::intrinsic_keys::lazy_chunk_of(name).is_some() =>
            {
                let n = crate::compiler::backend::intrinsic_keys::lazy_chunk_of(name)
                    .unwrap_or_default();
                let symbol = match args.first().map(|a| &a.kind) {
                    Some(ExprKind::FuncRef(c)) => self.program.funcs.get(*c).symbol.clone(),
                    _ => String::new(),
                };
                Expr::member(
                    Expr::Await(Box::new(Expr::call(
                        Expr::ident("$lazy"),
                        vec![Expr::Num(F64(n as f64)), Expr::ident(env_name(n))],
                    ))),
                    &symbol,
                )
            }
            ExprKind::Intrinsic { name, args, .. } => {
                let a = self.exprs(args, out);
                let e = match name.as_str() {
                    "structuralEq" => {
                        // The last argument is the type descriptor, which the
                        // generic walker would have to interpret at run time
                        // and which `eq_call` reads here instead.
                        let mut a = a;
                        let desc = a.pop();
                        match (desc, <[Expr; 2]>::try_from(a)) {
                            (Some(Expr::Num(F64(d))), Ok([lhs, rhs])) => {
                                self.eq_call(d as usize, lhs, rhs)
                            }
                            (_, Ok(pair)) => Expr::call(Expr::ident("$eq"), Vec::from(pair)),
                            (_, Err(a)) => Expr::call(Expr::ident("$eq"), a),
                        }
                    }
                    "structuralCompare" => {
                        let mut a = a;
                        let desc = match a.pop() {
                            Some(Expr::Num(F64(d))) => Some(d as usize),
                            _ => None,
                        };
                        self.cmp_call(desc, a)
                    }
                    "structuralHash" => {
                        // An `Option` in the shape needs the descriptor, which
                        // is last, to tell `.Some(x)` from `x`.
                        let mut a = a;
                        let desc = a.pop();
                        let v = a.remove(0);
                        match desc {
                            Some(Expr::Num(F64(d)))
                                if self.holds(d as usize, |d| matches!(d, Desc::Option(_))) =>
                            {
                                let d = Expr::ident(descriptor_name(d as usize));
                                Expr::call(Expr::ident("$hashD"), vec![v, d])
                            }
                            _ => Expr::call(Expr::ident("$hash"), vec![v]),
                        }
                    }
                    // Both are emitted with a value and the descriptor of its
                    // type, and with nothing else.
                    name @ ("structuralShow" | "structuralToJson") => {
                        // The descriptor, last, by name.
                        let mut a = a;
                        let desc = a.pop().map(|desc| match desc {
                            Expr::Num(F64(n)) => Expr::ident(descriptor_name(n as usize)),
                            other => other,
                        });
                        a.extend(desc);
                        let helper = if name == "structuralShow" {
                            "$show"
                        } else {
                            "$json_of"
                        };
                        Expr::call(Expr::ident(helper), a)
                    }
                    // The runner's end-of-block hook, which
                    // `middle::monomorphize` emits after every `test` body so
                    // that one implementation serves all three backends. It is
                    // an inline node rather than an intrinsic *function*
                    // because no Buri declaration produces it.
                    "test.leave" => Expr::call(Expr::ident("$test_leave"), a),
                    "test.at" => Expr::call(Expr::ident("$test_at"), a),
                    // The other half of the same lowering: whether to run this
                    // body again, which is `TestTasks.everyOrder`'s "once per
                    // completion order". The body calls itself when this
                    // answers true, so the reruns are the same tree on all
                    // three backends.
                    "test.replay" => Expr::call(Expr::ident("$test_replay"), a),
                    // `buri test --coverage`'s probe (`middle::coverage`). The
                    // runner appends `$coverage_hit` to a coverage build's bundle.
                    "coverage.hit" => Expr::call(Expr::ident("$coverage_hit"), a),
                    // `report` and `failExpected` with their values already
                    // rendered, by a hand-written `Show` the type reaches.
                    "testing_assert.reportShown" => {
                        Expr::call(Expr::ident("$testing_assert_reportShown"), a)
                    }
                    "testing_assert.failExpectedShown" => {
                        Expr::call(Expr::ident("$testing_assert_failExpectedShown"), a)
                    }
                    "contract.requires" => Expr::call(
                        Expr::ident("$abort"),
                        vec![Expr::Str("precondition violated".to_string())],
                    ),
                    "contract.invariant" => Expr::call(
                        Expr::ident("$abort"),
                        vec![Expr::Str("struct invariant violated".to_string())],
                    ),
                    other => {
                        self.missing.push(other.to_string());
                        Expr::Num(F64(0.0))
                    }
                };
                // None of these waits: the one inline node that does, a lazy
                // chunk's, has its own arm above.
                e
            }
            ExprKind::Error => Expr::Num(F64(0.0)),
        }
    }

    /// A template hole is rendered by its static type. `I8` and `F64` are both
    /// JS numbers, and `5` must not come out as `5.0`.
    /// A hole, rendered to a string from its static type.
    ///
    /// Every arm has to produce a string, because the parts are joined with
    /// `+`: two boolean holes side by side would otherwise add to `1`. `Str`
    /// and `Char` are already strings — a `Char` is a one-scalar string — and
    /// everything else says so explicitly.
    fn render_hole(&self, v: Expr, ty: &Ty) -> Expr {
        match self.tables.as_prim(ty) {
            Some(p) if p.is_integer() => Expr::call(Expr::ident("String"), vec![v]),
            Some(Prim::F32) => Expr::call(Expr::ident("$f32"), vec![v]),
            Some(p) if p.is_float() => Expr::call(Expr::ident("$f64"), vec![v]),
            Some(Prim::Str) | Some(Prim::Char) => v,
            _ => Expr::call(Expr::ident("$str"), vec![v]),
        }
    }

    /// Operands, in the order they are written.
    ///
    /// Evaluation order is specified as left to right (SPEC 8.2), and an
    /// operand that needs statements is the one place that is not free. Given
    /// `f(g(), match (x) { .. })`, the match becomes statements *before* the
    /// call, so `g()` — still sitting unevaluated in the argument list — would
    /// run after them. Anything computed before such an operand is therefore
    /// pinned to a binding placed ahead of those statements.
    ///
    /// A literal or a name is exempt: it denotes the same value wherever it is
    /// read, since the language has no assignment (SPEC 8.1).
    fn exprs(&mut self, xs: &[typed::Expr], out: &mut Vec<Stmt>) -> Vec<Expr> {
        let mut vals: Vec<Expr> = Vec::new();
        for x in xs {
            let v = self.after(&mut vals, x, out);
            vals.push(v);
        }
        vals
    }

    /// `x`'s value, evaluated after `vals`: when `x` needs statements first,
    /// each value in `vals` that isn't a literal is bound to a name ahead of
    /// them.
    fn after(&mut self, vals: &mut [Expr], x: &typed::Expr, out: &mut Vec<Stmt>) -> Expr {
        let before = out.len();
        let v = self.expr(x, out);
        if out.len() > before {
            let mut at = before;
            for prev in vals.iter_mut() {
                if prev.is_pure_literal() {
                    continue;
                }
                let name = self.fresh();
                let init = std::mem::replace(prev, Expr::ident(name.clone()));
                out.insert(
                    at,
                    Stmt::Var {
                        kind: VarKind::Const,
                        name,
                        init: Some(init),
                    },
                );
                at += 1;
            }
        }
        v
    }

    fn symbol(&self, i: FuncIdx) -> String {
        self.program.funcs.get(i).symbol.clone()
    }

    /// A literal is written in the representation its type has: `5` at `I32`
    /// and `5n` at `I64`, which is the whole of why the wide widths are exact.
    fn int_literal(&self, v: u128, neg: bool, ty: &Ty) -> Expr {
        if self.prim_of(ty).is_some_and(Prim::is_bigint) {
            let digits = v.to_string();
            return Expr::BigInt(if neg { format!("-{digits}") } else { digits });
        }
        let n = v as f64;
        Expr::Num(F64(if neg { -n } else { n }))
    }

    // -----------------------------------------------------------------------
    // Primitive operations
    // -----------------------------------------------------------------------

    /// The place parameter an operation written at `at` passes, for its abort
    /// to name, when that is in the program's own source: asked only by an
    /// operation that may abort.
    fn place(&mut self, at: Option<crate::diagnostics::Span>) -> Option<String> {
        let at = at.filter(|&at| self.program.sites.holds(at))?;
        self.func.places.push(at);
        Some(javascript::place_param(self.func.places.len() - 1))
    }

    /// `at` is where the operation was written, for an abort to name.
    fn prim_op(
        &mut self,
        op: PrimOp,
        p: Prim,
        [a, b]: [Expr; 2],
        at: Option<crate::diagnostics::Span>,
    ) -> Expr {
        let big = p.is_bigint();
        let float = p.is_float();
        // The bitwise operators, where the answer is already in hand.
        //
        // This belongs here and not in `javascript::simplify_bin`, because the
        // rewrites depend on the *width*: `x | 0` is the identity at 64 bits
        // and a truncation to 32 in JavaScript, so a folder that cannot see
        // the Buri type would be folding the wrong operator. Above 32 bits
        // each of these otherwise costs a call into the runtime.
        if p.is_integer() {
            if let Some(v) = fold_bitwise(op, p, &a, &b) {
                return v;
            }
        }
        match op {
            // A float is the one primitive `===` gets wrong, and only at
            // `NaN`. The ordering operators below keep IEEE's unordered
            // answer, which SPEC 6.2 still pins.
            PrimOp::Eq | PrimOp::Ne if float => {
                let same = float_eq(a, b);
                if op == PrimOp::Eq {
                    same
                } else {
                    Expr::un(UnOp::Not, same)
                }
            }
            PrimOp::Eq => Expr::bin(BinOp::StrictEq, a, b),
            PrimOp::Ne => Expr::bin(BinOp::StrictNe, a, b),
            // Text is the one primitive whose *order* JavaScript's operators
            // get wrong, the way a float is the one whose equality they do.
            // A `Str`, a `Template` and a `Char` are all JavaScript strings, so
            // `<` on one compares UTF-16 code units — and the language orders
            // text by Unicode scalar value (`str.buri`'s `compare`), which is
            // the other answer wherever an astral scalar meets one in
            // U+E000..U+FFFF. `$str_compare` is that order.
            //
            // `Order::Equal` is the tag 1, so the relation is the tag against
            // 1: one call and one comparison, which is the trick
            // `llvm/emit.rs::string_binary` plays on the native side against
            // `buri_rt_str_compare`. Equality is left above, because `===` on
            // two strings is already the right question.
            PrimOp::Lt | PrimOp::Le | PrimOp::Gt | PrimOp::Ge
                if matches!(p, Prim::Str | Prim::Template | Prim::Char) =>
            {
                let tag = Expr::call(Expr::ident("$str_compare"), vec![a, b]);
                let against = match op {
                    PrimOp::Lt => BinOp::Lt,
                    PrimOp::Le => BinOp::Le,
                    PrimOp::Gt => BinOp::Gt,
                    _ => BinOp::Ge,
                };
                Expr::bin(against, tag, Expr::Num(F64(1.0)))
            }
            PrimOp::Lt => Expr::bin(BinOp::Lt, a, b),
            PrimOp::Le => Expr::bin(BinOp::Le, a, b),
            PrimOp::Gt => Expr::bin(BinOp::Gt, a, b),
            PrimOp::Ge => Expr::bin(BinOp::Ge, a, b),
            // A `BigInt` has the bitwise operators themselves, and two
            // operands inside the type's range give a result inside it.
            // JavaScript's own `&` coerces to 32-bit signed and would have
            // discarded everything above bit 31.
            //
            // Unsigned and narrow, the native operators are exact, but their
            // result is *signed* 32-bit — `0x80000000 | 0` came back negative.
            // Narrowing the result to the type's own width fixes the
            // representation without touching the operation. The checker
            // refuses these operators on anything but an integer.
            PrimOp::BitAnd | PrimOp::BitOr | PrimOp::BitXor => {
                let jsop = match op {
                    PrimOp::BitAnd => BinOp::BitAnd,
                    PrimOp::BitOr => BinOp::BitOr,
                    _ => BinOp::BitXor,
                };
                let v = Expr::bin(jsop, a, b);
                if big || p.is_signed() {
                    v
                } else {
                    umask(v, p)
                }
            }
            PrimOp::Add | PrimOp::Sub | PrimOp::Mul => {
                let jsop = match op {
                    PrimOp::Add => BinOp::Add,
                    PrimOp::Sub => BinOp::Sub,
                    _ => BinOp::Mul,
                };
                let v = Expr::bin(jsop, a, b);
                // An integer answer outside its type aborts (SPEC 6.2). Code
                // that wants another answer at the boundary says so:
                // `checkedAdd`, `wrappingAdd`, `saturatingAdd`.
                if p.is_integer() {
                    Expr::in_range(v, p, self.place(at))
                } else {
                    self.rounded(v, p)
                }
            }
            // Integer division and remainder go through the runtime because
            // a zero divisor aborts — there is no answer to give. Divide by a
            // literal that is not zero and there is nothing to ask, so the
            // check and the call both go.
            //
            // A signed `MIN / -1` is the one quotient outside its type, so a
            // signed division is range-checked unless its divisor is a literal
            // other than `-1`.
            PrimOp::Div => {
                let check = p.is_signed() && int_literal(&b).is_none_or(|k| k == -1);
                let v = if float {
                    let v = Expr::bin(BinOp::Div, a, b);
                    return self.rounded(v, p);
                } else if nonzero_literal(&b) {
                    let v = Expr::bin(BinOp::Div, a, b);
                    // A `BigInt` quotient already truncates toward zero.
                    if big {
                        v
                    } else {
                        Expr::call(Expr::member(Expr::ident("Math"), "trunc"), vec![v])
                    }
                } else if big {
                    Expr::call(Expr::ident("$divb"), placed(vec![a, b], self.place(at)))
                } else {
                    Expr::call(Expr::ident("$divi"), placed(vec![a, b], self.place(at)))
                };
                if check {
                    Expr::in_range(v, p, self.place(at))
                } else {
                    v
                }
            }
            PrimOp::Rem => {
                if float {
                    let v = Expr::bin(BinOp::Rem, a, b);
                    self.rounded(v, p)
                } else if nonzero_literal(&b) {
                    Expr::bin(BinOp::Rem, a, b)
                } else if big {
                    Expr::call(Expr::ident("$remb"), placed(vec![a, b], self.place(at)))
                } else {
                    Expr::call(Expr::ident("$remi"), placed(vec![a, b], self.place(at)))
                }
            }
        }
    }

    /// [`Gen::prim_op`]'s one-operand operations.
    fn prim_unary(
        &mut self,
        op: UnaryOp,
        p: Prim,
        a: Expr,
        at: Option<crate::diagnostics::Span>,
    ) -> Expr {
        match op {
            UnaryOp::Not => Expr::un(UnOp::Not, a),
            // A `BigInt` complement of an unsigned value is negative and
            // needs narrowing back, and `~0` on a `U8` comes back as `-1`
            // rather than `255`, so an unsigned one is narrowed to its width.
            UnaryOp::BitNot => {
                if let Some(v) = int_literal(&a).and_then(|x| narrow_literal(p, !x)) {
                    return v;
                }
                let v = Expr::un(UnOp::BitNot, a);
                match (p.is_signed(), p.is_bigint()) {
                    (true, _) => v,
                    (false, true) => as_uint_n(p.bits(), v),
                    (false, false) => umask(v, p),
                }
            }
            // A signed minimum has no negation and aborts.
            UnaryOp::Neg if p.is_signed() => {
                let (lo, _) = p.int_range().unwrap_or_default();
                let plain = int_literal(&a).is_some_and(|x| x != lo);
                let v = Expr::un(UnOp::Neg, a);
                if plain {
                    v
                } else {
                    Expr::in_range(v, p, self.place(at))
                }
            }
            UnaryOp::Neg => {
                let v = Expr::un(UnOp::Neg, a);
                self.rounded(v, p)
            }
        }
    }

    /// `F32` is IEEE-754 binary32, and JavaScript has only binary64, so every
    /// `F32` result is rounded back. `F64` needs nothing.
    fn rounded(&self, v: Expr, p: Prim) -> Expr {
        if p == Prim::F32 {
            Expr::call(Expr::member(Expr::ident("Math"), "fround"), vec![v])
        } else {
            v
        }
    }

    // -----------------------------------------------------------------------
    // Descriptors and the test harness
    // -----------------------------------------------------------------------

    /// A descriptor's items: the caller fills the declared array with them.
    fn descriptor(&self, d: &Desc) -> Vec<Expr> {
        match d {
            Desc::Prim(p) => {
                // "i" is an integer and "I" a `BigInt` one. The runtime walkers
                // need the two apart only where JSON is involved: a document
                // carries a double, so decoding into one builds a `BigInt`.
                let tag = match p {
                    Prim::Str => "s",
                    Prim::Char => "c",
                    Prim::F32 | Prim::F64 => "f",
                    Prim::Bool => "b",
                    p if p.is_bigint() => "I",
                    _ => "i",
                };
                let mut desc = vec![Expr::Num(F64(0.0)), Expr::Str(tag.into())];
                // Decoding needs the type itself: an integer's bounds, and
                // whether a float is an `F32` (`runtime.js`'s `$json_into`).
                if p.is_integer() || *p == Prim::F32 {
                    desc.push(Expr::Str(p.name().into()));
                }
                desc
            }
            Desc::Unit => vec![Expr::Num(F64(1.0))],
            Desc::Struct {
                name,
                record,
                fields,
            } => vec![
                Expr::Num(F64(2.0)),
                Expr::Str(name.clone()),
                Expr::Bool(*record),
                Expr::Array(fields.iter().map(|f| Expr::Str(f.name.clone())).collect()),
                Expr::Array(
                    fields
                        .iter()
                        .map(|f| Expr::ident(descriptor_name(f.ty)))
                        .collect(),
                ),
            ],
            Desc::Enum { name, variants } => vec![
                Expr::Num(F64(3.0)),
                Expr::Str(name.clone()),
                Expr::Array(
                    variants
                        .iter()
                        .map(|v| {
                            Expr::Array(vec![
                                Expr::Str(v.name.clone()),
                                Expr::Bool(v.record),
                                Expr::Array(
                                    v.fields.iter().map(|f| Expr::Str(f.name.clone())).collect(),
                                ),
                                Expr::Array(
                                    v.fields
                                        .iter()
                                        .map(|f| Expr::ident(descriptor_name(f.ty)))
                                        .collect(),
                                ),
                            ])
                        })
                        .collect(),
                ),
                Expr::Bool(d.payloadless()),
            ],
            Desc::Array(inner) => {
                vec![Expr::Num(F64(4.0)), Expr::ident(descriptor_name(*inner))]
            }
            Desc::Tuple(items) => vec![
                Expr::Num(F64(5.0)),
                Expr::Array(
                    items
                        .iter()
                        .map(|t| Expr::ident(descriptor_name(*t)))
                        .collect(),
                ),
            ],
            Desc::Option(inner) => {
                vec![Expr::Num(F64(7.0)), Expr::ident(descriptor_name(*inner))]
            }
            Desc::Opaque(_) => vec![Expr::Num(F64(6.0))],
            // [9, list, toList, of]: an `IndexSet`, read as the list of its
            // members and built back from one.
            Desc::Members { list, to, from } => vec![
                Expr::Num(F64(9.0)),
                Expr::ident(descriptor_name(*list)),
                Expr::ident(self.symbol(*to)),
                Expr::ident(self.symbol(*from)),
            ],
            // [8, struct, masks, $unflag, $flag]: a `derive Flags` word, read
            // as the struct of `Bool`s it stands for, with the bit each field
            // is (`middle::flags`). Naming the two conversions here is what
            // keeps them out of a program with no such struct.
            Desc::Flags {
                name,
                record,
                fields,
                prim,
            } => {
                let word = self.tables.prim(*prim);
                let n = fields.len();
                let masks = (0..n)
                    .map(|i| self.int_literal(1u128 << (n - 1 - i), false, &word))
                    .collect();
                let plain = Desc::Struct {
                    name: name.clone(),
                    record: *record,
                    fields: fields.clone(),
                };
                vec![
                    Expr::Num(F64(8.0)),
                    Expr::Array(self.descriptor(&plain)),
                    Expr::Array(masks),
                    Expr::ident("$unflag"),
                    Expr::ident("$flag"),
                ]
            }
        }
    }

    // -----------------------------------------------------------------------
    // Structural equality, compiled at the type
    // -----------------------------------------------------------------------

    /// How values of the type descriptor `i` describes are compared.
    fn eq_kind(&self, i: usize) -> EqKind {
        match self.program.descriptors.get(i) {
            Some(Desc::Prim(p)) if p.is_float() => EqKind::Float,
            Some(Desc::Prim(_) | Desc::Unit | Desc::Flags { .. }) => EqKind::Identity,
            Some(e @ Desc::Enum { .. }) if e.payloadless() => EqKind::Identity,
            // A recursive type is as deep as its data, and a compiled
            // comparison is a call per level of it. `$eq` keeps its own stack.
            Some(Desc::Struct { .. } | Desc::Enum { .. } | Desc::Array(_) | Desc::Tuple(_))
                if !self.recursive(i) =>
            {
                EqKind::Compiled
            }
            // `Option`'s nesting is carried by a `{$n}` box that only the
            // runtime knows how to read, and an opaque type has no shape to
            // compile. Both answer correctly through `$eq` already.
            _ => EqKind::Generic,
        }
    }

    /// The ordering of two values of the described type. A shape with a float
    /// in it needs the descriptor, because `$cmp` cannot tell a float from an
    /// integer and only a float orders NaN last.
    fn cmp_call(&self, desc: Option<usize>, mut args: Vec<Expr>) -> Expr {
        match desc {
            Some(d) if self.holds(d, |d| matches!(d, Desc::Prim(p) if p.is_float())) => {
                args.push(Expr::ident(descriptor_name(d)));
                Expr::call(Expr::ident("$cmpd"), args)
            }
            _ => Expr::call(Expr::ident("$cmp"), args),
        }
    }

    /// Whether a descriptor `wanted` accepts is anywhere in the shape `root`
    /// describes.
    fn holds(&self, root: usize, wanted: impl Fn(&Desc) -> bool) -> bool {
        self.reaches(vec![root], |_, d| wanted(d))
    }

    /// Whether a value the descriptor `root` describes can hold another of
    /// its own type, and so be as deep as its data.
    fn recursive(&self, root: usize) -> bool {
        let mut known = self
            .recursive
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(answer) = known.get(&root) {
            return *answer;
        }
        let mut first = Vec::new();
        self.push_parts(root, &mut first);
        let answer = self.reaches(first, |i, _| i == root);
        known.insert(root, answer);
        answer
    }

    /// Whether a descriptor `wanted` accepts is in the shapes `todo` holds.
    fn reaches(&self, mut todo: Vec<usize>, wanted: impl Fn(usize, &Desc) -> bool) -> bool {
        let mut seen = vec![false; self.program.descriptors.len()];
        while let Some(i) = todo.pop() {
            match seen.get_mut(i) {
                Some(s) if !*s => *s = true,
                _ => continue,
            }
            match self.program.descriptors.get(i) {
                Some(d) if wanted(i, d) => return true,
                _ => self.push_parts(i, &mut todo),
            }
        }
        false
    }

    /// The descriptors of the parts of a value of descriptor `i`.
    fn push_parts(&self, i: usize, todo: &mut Vec<usize>) {
        match self.program.descriptors.get(i) {
            Some(Desc::Struct { fields, .. }) => todo.extend(fields.iter().map(|f| f.ty)),
            Some(Desc::Enum { variants, .. }) => {
                todo.extend(variants.iter().flat_map(|v| v.fields.iter().map(|f| f.ty)));
            }
            Some(Desc::Array(t) | Desc::Option(t)) => todo.push(*t),
            Some(Desc::Tuple(ts)) => todo.extend(ts.iter().copied()),
            _ => {}
        }
    }

    /// The expression that compares two values of the described type.
    fn eq_call(&self, i: usize, a: Expr, b: Expr) -> Expr {
        match self.eq_kind(i) {
            EqKind::Identity => Expr::bin(BinOp::StrictEq, a, b),
            EqKind::Float => float_eq(a, b),
            EqKind::Compiled => Expr::call(Expr::ident(eq_name(i)), vec![a, b]),
            EqKind::Generic => Expr::call(Expr::ident("$eq"), vec![a, b]),
        }
    }

    /// The comparison for descriptor `i`, as its own function — or `None` for
    /// the types that need none, because `===` or `$eq` already says it.
    ///
    /// Every one of these begins `if (a === b) return true;`. SPEC 7.2 makes
    /// `==` an equivalence relation, so a reference that is already known to
    /// be the same value is already known to be equal, and the walk below can
    /// only reach the same answer more slowly.
    fn eq_decl(&self, i: usize) -> Option<Stmt> {
        if self.eq_kind(i) != EqKind::Compiled {
            return None;
        }
        let a = || Expr::ident("a");
        let b = || Expr::ident("b");
        let at = |e: Expr, k: usize| Expr::index(e, Expr::Num(F64(k as f64)));
        let mut body = vec![Stmt::If {
            cond: Expr::bin(BinOp::StrictEq, a(), b()),
            then: vec![Stmt::Return(Some(Expr::Bool(true)))],
            else_: Vec::new(),
        }];

        // The conjunction comparing a run of components held at `offset..`.
        let fields = |types: &[usize], offset: usize| -> Expr {
            let mut it = types
                .iter()
                .enumerate()
                .map(|(k, t)| self.eq_call(*t, at(a(), k + offset), at(b(), k + offset)));
            match it.next() {
                None => Expr::Bool(true),
                Some(first) => it.fold(first, |acc, x| Expr::bin(BinOp::And, acc, x)),
            }
        };

        match self.program.descriptors.get(i)? {
            Desc::Struct { fields: fs, .. } => {
                let types: Vec<usize> = fs.iter().map(|f| f.ty).collect();
                body.push(Stmt::Return(Some(fields(&types, 0))));
            }
            Desc::Tuple(types) => {
                body.push(Stmt::Return(Some(fields(types.as_slice(), 0))));
            }
            Desc::Array(inner) => {
                let len = |e: Expr| Expr::member(e, "length");
                let idx = || Expr::ident("$i");
                body.push(Stmt::If {
                    cond: Expr::bin(BinOp::StrictNe, len(a()), len(b())),
                    then: vec![Stmt::Return(Some(Expr::Bool(false)))],
                    else_: Vec::new(),
                });
                // An indexed loop, so nothing allocates an iterator per call.
                body.push(Stmt::Var {
                    kind: VarKind::Let,
                    name: "$i".into(),
                    init: Some(Expr::Num(F64(0.0))),
                });
                let step = self.eq_call(*inner, Expr::index(a(), idx()), Expr::index(b(), idx()));
                body.push(Stmt::While {
                    cond: Expr::bin(BinOp::Lt, idx(), len(a())),
                    body: vec![
                        Stmt::If {
                            cond: Expr::un(UnOp::Not, step),
                            then: vec![Stmt::Return(Some(Expr::Bool(false)))],
                            else_: Vec::new(),
                        },
                        Stmt::Expr(Expr::Assign {
                            target: Box::new(idx()),
                            value: Box::new(Expr::bin(BinOp::Add, idx(), Expr::Num(F64(1.0)))),
                        }),
                    ],
                });
                body.push(Stmt::Return(Some(Expr::Bool(true))));
            }
            Desc::Enum { variants, .. } => {
                // The tag first: two different variants are never equal, and
                // once the tag agrees the payload is known.
                body.push(Stmt::If {
                    cond: Expr::bin(BinOp::StrictNe, at(a(), 0), at(b(), 0)),
                    then: vec![Stmt::Return(Some(Expr::Bool(false)))],
                    else_: Vec::new(),
                });
                let cases: Vec<(Option<Expr>, Vec<Stmt>)> = variants
                    .iter()
                    .enumerate()
                    .map(|(k, v)| {
                        // Payloads start at 1: slot 0 is the tag.
                        let types: Vec<usize> = v.fields.iter().map(|f| f.ty).collect();
                        (
                            Some(Expr::Num(F64(k as f64))),
                            vec![Stmt::Return(Some(fields(&types, 1)))],
                        )
                    })
                    .chain(std::iter::once((
                        None,
                        vec![Stmt::Return(Some(Expr::Bool(false)))],
                    )))
                    .collect();
                body.push(Stmt::Switch {
                    disc: at(a(), 0),
                    cases,
                });
            }
            _ => return None,
        }
        Some(Stmt::Func {
            name: eq_name(i),
            params: vec!["a".into(), "b".into()],
            body,
            // Structural equality is a walk over values the program already
            // holds; nothing in one waits.
            is_async: false,
        })
    }

    fn test_harness(&mut self) -> Stmt {
        let cases: Vec<Expr> = self
            .program
            .roots
            .tests()
            .iter()
            .map(|t| {
                Expr::Array(vec![
                    Expr::Str(t.name.clone()),
                    Expr::Str(t.module.clone()),
                    Expr::ident(self.symbol(t.func.func())),
                ])
            })
            .collect();
        // `$cases` is built as a tree rather than as text so that the names in
        // it are identifiers the later passes can rewrite. Two tests with the
        // same body are one function afterwards, and each still reports under
        // its own name.
        self.extra.push(Stmt::Var {
            kind: VarKind::Const,
            name: "$cases".into(),
            init: Some(Expr::Array(cases)),
        });
        // `async`, and each case awaited, because a test that reaches a
        // suspending host call is printed `async` and hands back a promise —
        // one that would otherwise be recorded as a pass before the test had
        // run. Awaiting a case that is not `async` costs a microtask and
        // changes nothing, which is why this is unconditional: the driver is
        // one function shared by every case in the artifact.
        //
        // `$t.from` is the handle table's length as the block starts, which is
        // what makes `$test_leave` a question about *this* block's doubles: the
        // table grows for the life of the process. `buri_rt_test_enter` marks
        // the same watermark natively, and this is the line that has to do it
        // here because JavaScript has no `enter`.
        //
        // `order` is the sentence naming the order the tasks completed in and
        // the seed that replays it, and it is a **sibling of `error`** rather
        // than a field inside it, because it is a fact about the run and not
        // about the throw: `cli/runtime/testing.rs`'s `note_failure` writes it
        // in the same position, and `commands/test.rs`'s `parse_results` reads
        // one record. `undefined` where a block scheduled nothing —
        // `JSON.stringify` drops the key, so the artifact a suite without
        // `tasks()` produces is the bytes it always produced.
        //
        // `ns` is how long the test took, for `buri test --verbose`. It reads
        // `performance.now()` because the action's clock freezes `Date.now()`
        // (`build/spawn.rs`), and `cli/runtime/testing.rs` times a native
        // block the same way, from the block's start to its end.
        //
        // `$case` runs one test and answers its record, and `$run` runs every
        // test the filter keeps, in order, in the suite's one process.
        Stmt::Raw(String::from(
            "async function $case(n,m,f){\
             $t.from=$t.h.length;$t.pass=0n;$t.total=1n;$t.note=null;\
             const s=performance.now(),ns=()=>Math.round((performance.now()-s)*1e6);\
             try{await f();return{name:n,module:m,ok:true,ns:ns()};}\
             catch(e){return{name:n,module:m,ok:false,ns:ns(),\
             error:e&&e.$assert?e.$assert:{message:$reason(e)??String(e&&e.message||e)},\
             order:$taskOrderNote()||undefined,\
             stack:e&&e.stack||\"\"};}}\
             async function $run(filter){const out=[];for(const[n,m,f]of $cases){\
             if(filter&&!n.includes(filter))continue;out.push(await $case(n,m,f));}\
             return out;}",
        ))
    }
}

fn assign(name: &str, value: Expr) -> Stmt {
    Stmt::Expr(Expr::Assign {
        target: Box::new(Expr::ident(name.to_string())),
        value: Box::new(value),
    })
}

/// Checks that every intrinsic the program reaches exists in the runtime.
pub fn check_intrinsics(missing: &[String]) -> Vec<String> {
    let known = runtime_names();
    missing
        .iter()
        .filter(|m| {
            let name = format!("${}", m.replace('.', "_"));
            known.binary_search(&name.as_str()).is_err()
        })
        .cloned()
        .collect()
}

/// A runtime call's arguments, then `at`, the place parameter an abort in it
/// names, where there is one.
fn placed(mut args: Vec<Expr>, at: Option<String>) -> Vec<Expr> {
    args.extend(at.map(Expr::Ident));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(i: usize) -> Expr {
        Expr::ident(format!("$$arg{i}"))
    }

    fn survey(e: &Expr) -> Vec<(&str, bool)> {
        let mut out = Vec::new();
        survey_args(e, false, &mut out);
        out
    }

    /// `build.rs` bakes the runtime's declarations and names; they are what
    /// splitting and stripping it here would answer.
    #[test]
    fn the_baked_runtime_is_the_runtime_split_and_stripped() {
        let src = crate::compiler::backend::js::runtime_source();
        let split = super::super::runtime_text::split_declarations(src);
        let baked = |pretty: bool| {
            runtime_declarations(pretty)
                .iter()
                .map(|d| (d.name.to_string(), d.src.to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(baked(true), split);
        let stripped: Vec<_> = (split.iter())
            .map(|(name, src)| (name.clone(), super::super::runtime_text::strip(src)))
            .collect();
        assert_eq!(baked(false), stripped);
        assert_eq!(
            runtime_names(),
            super::super::runtime_text::declared_names(src)
        );
    }

    /// The shape every runtime forwarder has: each argument once, in order,
    /// unconditionally. This is the case inlining exists for.
    #[test]
    fn a_plain_forwarder_uses_each_argument_once_in_order() {
        let e = Expr::call(Expr::ident("$str_split"), vec![arg(0), arg(1), arg(2)]);
        assert_eq!(
            survey(&e),
            vec![
                ("$str_split", false),
                ("$$arg0", false),
                ("$$arg1", false),
                ("$$arg2", false)
            ]
        );
    }

    /// `signum` names its argument three times. Pasting it at a call site
    /// would evaluate the argument three times.
    #[test]
    fn a_repeated_argument_is_seen() {
        let v = arg(0);
        let e = Expr::cond(
            Expr::bin(BinOp::Lt, v.clone(), Expr::Num(F64(0.0))),
            Expr::Num(F64(-1.0)),
            Expr::cond(
                Expr::bin(BinOp::Gt, v.clone(), Expr::Num(F64(0.0))),
                Expr::Num(F64(1.0)),
                v,
            ),
        );
        let reads = survey(&e);
        assert_eq!(reads.iter().filter(|(n, _)| *n == "$$arg0").count(), 3);
    }

    /// An argument under a `?:` branch might not run at all.
    #[test]
    fn an_argument_under_a_branch_is_conditional() {
        let e = Expr::cond(Expr::ident("c"), arg(0), Expr::Num(F64(0.0)));
        assert_eq!(survey(&e), vec![("c", false), ("$$arg0", true)]);
    }

    /// So is the right operand of a short circuit.
    #[test]
    fn an_argument_after_a_short_circuit_is_conditional() {
        let e = Expr::bin(BinOp::And, Expr::ident("c"), arg(0));
        assert_eq!(survey(&e), vec![("c", false), ("$$arg0", true)]);
        let e = Expr::bin(BinOp::And, arg(0), Expr::ident("c"));
        assert_eq!(survey(&e), vec![("$$arg0", false), ("c", true)]);
    }

    /// Evaluation order is specified, so an expansion that reads its second
    /// argument first is not the call it replaces.
    #[test]
    fn arguments_out_of_order_are_seen() {
        let e = Expr::call(Expr::ident("$f"), vec![arg(1), arg(0)]);
        assert_eq!(
            survey(&e),
            vec![("$f", false), ("$$arg1", false), ("$$arg0", false)]
        );
    }

    /// The `Await` suffix, in both directions.
    ///
    /// `Gen::intrinsic` compiles a key to `$xAwait` instead of `$x` when the
    /// instantiation's step waits, and the whole of the convention is that
    /// suffix — so the two ways it can rot are a twin with no original beside
    /// it (a name nothing ever reaches) and a `*Ctx` combinator with no twin
    /// (the bug this exists to stop: a step that waits, run and not awaited,
    /// answering a promise where a value belongs).
    ///
    /// The second half is asked of `core/list` only. `HostTasks.parallel` and
    /// its double are handed a context too, and they need no twin: they wait
    /// whoever calls them, so their one body is already `async`.
    #[test]
    fn every_awaiting_runtime_twin_is_a_ctx_step_and_every_list_ctx_step_has_one() {
        let names = runtime_names();
        for name in names.iter().filter_map(|n| n.strip_suffix("Await")) {
            assert!(
                names.contains(&name),
                "`{name}Await` has no `{name}` beside it, so nothing ever reaches it"
            );
            let key = name.trim_start_matches('$').replace('_', ".");
            assert!(
                crate::compiler::backend::intrinsic_keys::ctx_step_key(&key),
                "`{name}Await` awaits a step, and `{key}` is not a key that is \
                 handed one"
            );
        }
        for key in [
            "list.foldCtx",
            "list.foldResultCtx",
            "list.mapCtx",
            "list.filterCtx",
            "list.filterMapCtx",
        ] {
            assert!(crate::compiler::backend::intrinsic_keys::ctx_step_key(key));
            let name = format!("${}Await", key.replace('.', "_"));
            assert!(
                names.contains(&name.as_str()),
                "`{key}` hands its step the context, so the runtime needs `{name}`"
            );
        }
    }

    #[test]
    fn size_counts_every_node() {
        assert_eq!(js_size(&Expr::ident("x")), 1);
        assert_eq!(
            js_size(&Expr::call(Expr::ident("f"), vec![Expr::ident("x")])),
            3
        );
    }
}
