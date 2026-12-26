//! Inlining and folding, over the monomorphized tree. The folding is
//! interleaved with the inlining rather than a pass of its own, because
//! inlining a constructor into a projection is what makes most folding
//! possible and folding is what exposes the next round's call sites.
//!
//! This runs between monomorphization and the backend, which is the one point
//! where the whole program is present, every type is concrete, and nothing has
//! been committed to JavaScript yet. Because Buri has no dynamic dispatch, the
//! call graph here is exact (see `monomorphize.rs`), so a decision taken from it is a
//! fact rather than an estimate.
//!
//! **Function indices never move.** `Program::entry` and `TestEntry::func` are
//! `FuncIdx`, as are the callees of `CallFunc` and `FuncRef`. Everything
//! here rewrites bodies in place; a function nothing calls any more is left for
//! `javascript::eliminate_dead` to drop by name.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "every operand is a count of things already in memory — nodes in a body, functions in the program, slots in one function's local table — and nothing here subtracts, so no sum or product can leave the range of the machine holding them"
)]

use crate::compiler::middle::layout::Cycles;
use crate::compiler::middle::monomorphize::{Func, Program};
use crate::compiler::middle::strongly_connected;
use crate::compiler::semantics::layered::{Dense, Shift};
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Stmt};
use crate::compiler::semantics::types::{FuncIdx, LocalId, Ty, TyConId};
use std::collections::HashMap;

/// How many times the pipeline may run.
///
/// A body pasted into a caller is not walked again in the same round, so a
/// call it holds that the caller could inline waits for the next one; the
/// loop also stops early once a round changes nothing, which is why the
/// ceiling can be a constant rather than something a caller tunes.
const ROUNDS: usize = 3;

/// What a run of the pipeline changed.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Stats {
    pub inlined: usize,
}

/// A body at or below this many nodes is inlined wherever it is called: a
/// projection, a literal, or a single call, where the call itself was most of
/// the cost. Higher than this and a function called from several places costs
/// more in duplicated code than it saves in frames.
const TRIVIAL: usize = 6;

/// A body with exactly one call site and no other reference is inlined at
/// that site up to this size: moving it costs nothing, because the original
/// becomes unreachable and is dropped.
const SINGLE_USE: usize = 96;

/// A function stops accepting inlined bodies once it has grown past
/// `original * 2 + this`. Without a ceiling, a chain of small functions can
/// compound.
const GROWTH: usize = 96;

/// A body called with a lambda that captures as an argument is inlined at that
/// call up to this size, wherever else it is called. Pasted, the lambda is a
/// `let` that `known_calls` makes a direct call of, so the call allocates no
/// closure for its captures and goes through no thunk, and LLVM sees the
/// lambda's body where it is used.
///
/// Only a lambda that captures: one that captures nothing, or a function
/// reference, allocates nothing, so pasting saves only an indirect call. Those
/// are common, and taking them too cost dev codegen 17% more on the goals'
/// monorepo.
const HANDED: usize = 64;

/// A single-use body handed a lambda is inlined at its one call up to this
/// size, whether the lambda captures or not. As with [`SINGLE_USE`], the body
/// moves rather than copies, so nothing is built twice; pasted, the lambda is a
/// `let` that `known_calls` makes a direct call of, which LLVM can inline,
/// where the callee alone calls it through a pointer, as `Map.alter` did its
/// `update`.
const LENT: usize = 384;

/// Inlines and folds every function, callees before callers.
///
/// **What a function ends up as depends only on its own body and on what its
/// callees ended up as.** Callees go first, so a caller always pastes a
/// callee's finished body. What it decides from is either fixed before the
/// pass, from the program as monomorphization built it (see [`Graph`]), or a
/// callee's finished size. So copies that trivial inlining makes never change
/// which callee counts as single-use. Neither the order of the function table nor anything a
/// different part of the program does can change a function's result, which is
/// what lets two programs build a function they share alike.
pub fn run(program: &mut Program) -> Stats {
    let mut stats = Stats::default();
    let mut own: Dense<FuncIdx, Own> = program.funcs.map(Own::of);
    // Measured once, from the original bodies: the ceiling must not move as
    // inlining grows a function, or a chain of small functions compounds.
    let limits: Dense<FuncIdx, usize> = own.map(|o| o.size * 2 + GROWTH);
    let mut live = Live::of(program, &own);
    let graph = Graph::of(program, &own, &live);

    // Whether a walk of a function's body could act on something the last one
    // didn't: it pasted or folded something, or it was never walked.
    let mut dirty = program.funcs.map(|_| true);
    // When each function's facts last changed, and when each function was last
    // looked at, counted in looks. A function that is not dirty and whose
    // callees' facts are older than its last look would decide everything as
    // it did then, and change nothing, so it is skipped.
    let mut changed = program.funcs.map(|_| 0usize);
    let mut seen = program.funcs.map(|_| 0usize);
    let mut step = 0;
    for _ in 0..ROUNDS {
        let mut round = 0;
        for &i in &graph.order {
            step += 1;
            let last = std::mem::replace(seen.get_mut(i), step);
            if !*dirty.get(i) && own.get(i).callees().all(|j| *changed.get(j) < last) {
                continue;
            }
            let walked = walk(program, &own, &graph, &mut live, i, *limits.get(i));
            for j in walked.moved {
                *own.get_mut(j) = Own::of(program.funcs.get(j));
            }
            let touched = walked.inlined > 0 || walked.folded > 0;
            if touched {
                let before = own.get(i).facts();
                *own.get_mut(i) = Own::of(program.funcs.get(i));
                if own.get(i).facts() != before {
                    *changed.get_mut(i) = step;
                }
            }
            *dirty.get_mut(i) = touched;
            round += walked.inlined;
        }
        stats.inlined += round;
        if round == 0 {
            break;
        }
    }
    stats
}

// ---------------------------------------------------------------------------
// Folding
// ---------------------------------------------------------------------------

/// Whether an expression can be dropped without changing what a program does.
///
/// Deliberately narrow: no call of any kind answers `true`, so this needs no
/// purity analysis over the call graph and cannot be wrong about one. It is
/// enough for the rewrites below, which only ever discard a field expression
/// that a projection or an update replaces.
fn discardable(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(..)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::FuncRef(..)
        | ExprKind::Lambda { .. } => true,
        ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { args: xs, .. }
        | ExprKind::Tuple(xs)
        | ExprKind::Array { elems: xs, .. } => xs.iter().all(discardable),
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => discardable(base),
        _ => false,
    }
}

/// Whether [`fold_expr`] might rewrite this node. Every rewrite it makes is at
/// a node this answers `true` for, or above one it just rewrote.
fn foldable(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
            matches!(base.kind, ExprKind::StructLit { .. } | ExprKind::Tuple(_))
        }
        ExprKind::StructUpdate { base, .. } => matches!(base.kind, ExprKind::StructLit { .. }),
        ExprKind::If { cond, .. } => matches!(cond.kind, ExprKind::Bool(_)),
        ExprKind::Block { stmts, .. } => stmts.is_empty(),
        _ => false,
    }
}

/// Rewrites that only pay off once a body has been pasted into its caller.
///
/// Reading a field straight out of the record being built, and updating a
/// record that was built on the spot, both look pointless in source and both
/// are what inlining a one-line accessor or constructor produces.
fn fold_expr(e: &mut Expr) -> usize {
    let mut n = 0;
    typed::children_mut(e, &mut |child| n += fold_expr(child));

    let replacement = match &mut e.kind {
        // `S { a: x, b: y }.a` is `x`, as long as `y` had nothing to do.
        ExprKind::Field { base, index } | ExprKind::TupleIndex { base, index } => {
            let index = index.index();
            let fields = match &mut base.kind {
                ExprKind::StructLit { fields, .. } | ExprKind::Tuple(fields) => fields,
                _ => return n,
            };
            // The checker keeps `index` inside the record or tuple it reads.
            if !fields
                .iter()
                .enumerate()
                .all(|(i, f)| i == index || discardable(f))
            {
                return n;
            }
            fields.swap_remove(index)
        }
        // `S { ..S { a: x, b: y }, b: z }` is `S { a: x, b: z }`, provided the
        // `y` it replaces had nothing to do.
        ExprKind::StructUpdate { base, updates, .. } => {
            let ExprKind::StructLit { con, targs, fields } = &mut base.kind else {
                return n;
            };
            if !updates
                .iter()
                .all(|(i, _)| fields.get(i.index()).is_some_and(discardable))
            {
                return n;
            }
            let (con, targs) = (*con, targs.clone());
            let mut fields = std::mem::take(fields);
            // Every index was just checked against this vector, which nothing
            // has resized since.
            for (i, v) in std::mem::take(updates) {
                #[expect(
                    clippy::indexing_slicing,
                    reason = "checked against `fields` just above"
                )]
                let slot = &mut fields[i.index()];
                *slot = v;
            }
            Expr::new(ExprKind::StructLit { con, targs, fields }, e.ty, e.span)
        }
        ExprKind::If { cond, then, else_ } => match cond.kind {
            ExprKind::Bool(true) => (**then).clone(),
            ExprKind::Bool(false) => (**else_).clone(),
            _ => return n,
        },
        // A block that binds nothing is its own tail.
        ExprKind::Block { stmts, tail } if stmts.is_empty() => match tail.take() {
            Some(t) => *t,
            None => return n,
        },
        _ => return n,
    };
    *e = replacement;
    n + 1
}

// ---------------------------------------------------------------------------
// Facts
// ---------------------------------------------------------------------------

/// The call graph as monomorphization built it, before anything is inlined.
///
/// Fixed for the whole pass. Inlining never makes or breaks a cycle: a caller
/// only pastes a callee outside its own cycle, which adds edges the graph
/// already reached through that callee. And single-use is a fact about the
/// program as written, so a copy that trivial inlining makes of a call doesn't
/// turn its callee from single-use into shared, and moving a body doesn't turn
/// a shared callee into single-use.
struct Graph {
    /// Every function, callees before callers, a cycle's members together.
    order: Vec<FuncIdx>,
    /// In a call-graph cycle, including a self-call.
    recursive: Dense<FuncIdx, bool>,
    /// For a function with one direct call and no other reference, the
    /// function that call is in. It is inlined there and nowhere else, unless
    /// it is trivial.
    single: Dense<FuncIdx, Option<FuncIdx>>,
    /// Each function's size as monomorphization built it. A trivial function
    /// stays trivial once it takes its callees' bodies: a wrapper that takes
    /// its single-use callee's body is still inlined into its callers.
    built: Dense<FuncIdx, usize>,
    /// The return type of a function that calls itself and of each function
    /// it calls that returns the same type, when that type's values box some
    /// of their fields, as a tree's nodes do: what [`Graph::rebuilds`] asks
    /// for.
    rebuilt: HashMap<FuncIdx, Ty>,
}

impl Graph {
    /// `live` holds the counts before anything is pasted.
    fn of(program: &Program, own: &Dense<FuncIdx, Own>, live: &Live) -> Graph {
        let mut recursive = own.map(|_| false);
        let mut single = own.map(|_| None);
        for (i, o) in own.entries() {
            for &(j, call) in &o.edges {
                if call.is_call() && live.single(j) {
                    *single.get_mut(j) = Some(i);
                }
                if j == i {
                    *recursive.get_mut(i) = true;
                }
            }
        }
        // Before the cycles join in: only a self-call hands a caller its own
        // answer.
        let rebuilt = Self::rebuilt(program, own, &recursive);
        // The whole call graph, not the tail-call subset `tail_calls` builds.
        let edges: Dense<FuncIdx, Vec<FuncIdx>> =
            own.map(|o| o.edges.iter().map(|(j, _)| *j).collect());
        let mut order = Vec::with_capacity(own.len());
        for group in strongly_connected(&edges).iter() {
            if group.len() > 1 {
                for &i in group {
                    *recursive.get_mut(i) = true;
                }
            }
            order.extend_from_slice(group);
        }
        Graph {
            order,
            recursive,
            single,
            built: own.map(|o| o.size),
            rebuilt,
        }
    }

    /// [`Graph::rebuilt`]. Whether a type boxes fields is asked only of a
    /// function that calls itself and names another of its return type, once
    /// a type.
    fn rebuilt(
        program: &Program,
        own: &Dense<FuncIdx, Own>,
        calls_itself: &Dense<FuncIdx, bool>,
    ) -> HashMap<FuncIdx, Ty> {
        let mut rebuilt = HashMap::new();
        let mut boxes: HashMap<TyConId, bool> = HashMap::new();
        let ret = |f: FuncIdx| program.funcs.get(f).ret;
        for (i, o) in own.entries().filter(|&(i, _)| *calls_itself.get(i)) {
            let ty = ret(i);
            let Some(con) = ty.head() else { continue };
            for &(j, _) in &o.edges {
                if j != i
                    && ret(j) == ty
                    && *boxes
                        .entry(con)
                        .or_insert_with(|| Cycles::reaches_itself(&program.shapes, con))
                {
                    rebuilt.insert(i, ty);
                    rebuilt.insert(j, ty);
                }
            }
        }
        rebuilt
    }

    /// Whether `caller` may replace a call to `callee` with its body, while
    /// `caller` is still within its limit: `callee` is trivial as it ended up,
    /// or it was trivial as built, is single-use with its call in `caller`, or
    /// [`Graph::rebuilds`] it, and it ended up within [`SINGLE_USE`]; or it is
    /// single-use, handed a lambda, and within [`LENT`].
    ///
    /// The cap is on the finished body. Without it, a chain of thousands of
    /// wrappers, each pasting the one before, grows without bound, and bodies
    /// that grew as they took their own callees cost bench `full` 16% more dev
    /// codegen.
    ///
    /// A caller never inlines itself: a self-call makes it recursive.
    ///
    /// The `has_try` condition is the one that is not a heuristic. `?`
    /// compiles to a `return` in the enclosing JavaScript function
    /// (`generate::expr`), so a body carrying one, pasted into a caller, would
    /// return from *that* caller — skipping everything it meant to do with the
    /// result, at a type the caller does not even return. Nothing catches that
    /// afterwards.
    fn inlinable(
        &self,
        own: &Dense<FuncIdx, Own>,
        caller: FuncIdx,
        callee: FuncIdx,
        call: Use,
        args: Option<&[Expr]>,
    ) -> bool {
        let c = own.get(callee);
        if *self.recursive.get(callee) || c.has_try {
            return false;
        }
        let small = c.size <= SINGLE_USE;
        let trivial = c.size <= TRIVIAL || (*self.built.get(callee) <= TRIVIAL && small);
        trivial
            || (*self.single.get(callee) == Some(caller)
                && (small || (call != Use::Call && c.size <= LENT)))
            || (call == Use::Handed && c.size <= HANDED)
            || (call == Use::Call && small && self.rebuilds(caller, callee, args))
    }

    /// Whether a call from `caller` to `callee` hands `callee` an answer of
    /// `caller` itself, as `balance(insert(left, key), ...)` inside `insert`,
    /// and `callee` returns `caller`'s type, one that boxes fields of its own.
    /// Such a callee is inlined there up to [`SINGLE_USE`], wherever else it is
    /// called. `args` is `None` while a body's candidates are counted ahead
    /// of its walk; the walk checks each call's arguments when it reaches it.
    ///
    /// A recursive function that rebuilds a tree takes its node apart into
    /// registers and frees the blocks that held it. Called, the callee boxes
    /// the same fields again in blocks it allocates; pasted, the caller's
    /// lowering builds them in the blocks it freed. A red-black insert that
    /// way allocated about 9.6 blocks a step, and one once its balances were
    /// pasted.
    fn rebuilds(&self, caller: FuncIdx, callee: FuncIdx, args: Option<&[Expr]>) -> bool {
        self.rebuilt
            .get(&callee)
            .is_some_and(|ty| self.rebuilt.get(&caller) == Some(ty))
            && args.is_none_or(|args| args.iter().any(|a| called(a) == Some(caller)))
    }
}

/// The function `e` calls directly, if it is a direct call.
fn called(e: &Expr) -> Option<FuncIdx> {
    match &e.kind {
        ExprKind::CallFunc { func, .. } => Some(*func),
        _ => None,
    }
}

/// How a body names a function.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    /// As a value.
    Ref,
    /// By a direct call.
    Call,
    /// By a direct call with a lambda that captures among its arguments.
    Handed,
    /// By a direct call with a lambda among its arguments, none capturing.
    Lent,
}

impl Use {
    fn of(args: &[Expr]) -> Use {
        let mut call = Use::Call;
        for a in args {
            if let ExprKind::Lambda { captures, .. } = &a.kind {
                if !captures.is_empty() {
                    return Use::Handed;
                }
                call = Use::Lent;
            }
        }
        call
    }

    fn is_call(self) -> bool {
        self != Use::Ref
    }
}

/// What one function's own body says, from one walk of it.
///
/// A function is measured again only when a walk changed its body, rather than
/// every function every round.
struct Own {
    size: usize,
    has_try: bool,
    /// Every function this body names, in walk order, and how.
    edges: Vec<(FuncIdx, Use)>,
    /// Holds a node [`fold_expr`] could rewrite. Without one, and with nothing
    /// pasted in since, a fold would walk the body and change nothing.
    folds: bool,
}

impl Own {
    fn of(func: &Func) -> Own {
        let mut own = Own {
            size: 0,
            has_try: false,
            edges: Vec::new(),
            folds: false,
        };
        let Some(body) = func.body() else { return own };
        typed::walk(body, &mut |e| {
            own.size += 1;
            match &e.kind {
                ExprKind::CallFunc { func, args } => own.edges.push((*func, Use::of(args))),
                ExprKind::FuncRef(func) => own.edges.push((*func, Use::Ref)),
                ExprKind::Try { .. } => own.has_try = true,
                _ => {}
            }
            own.folds |= foldable(e);
        });
        own
    }

    /// The functions this body calls directly, which are the only ones the
    /// inliner can paste into it.
    fn callees(&self) -> impl Iterator<Item = FuncIdx> + '_ {
        self.calls().map(|(j, _)| j)
    }

    /// Each direct call this body makes, with what it hands its callee.
    fn calls(&self) -> impl Iterator<Item = (FuncIdx, Use)> + '_ {
        self.edges
            .iter()
            .copied()
            .filter(|(_, call)| call.is_call())
    }

    /// What a caller decides from, besides the graph: a change here is why a
    /// caller is walked again.
    fn facts(&self) -> (usize, bool) {
        (self.size, self.has_try)
    }
}

// ---------------------------------------------------------------------------
// Inlining
// ---------------------------------------------------------------------------

/// What one walk of a caller did.
struct Walked {
    /// Calls inlined.
    inlined: usize,
    /// Folds made after them.
    folded: usize,
    /// The callees whose body was moved into the caller rather than copied.
    moved: Vec<FuncIdx>,
}

/// Inlines into function `i` the calls [`Graph::inlinable`] allows, then folds
/// it.
///
/// Serial on purpose. Callers wait for their callees, and cutting the order
/// into levels, one pool start per level, measured slower than this on every
/// corpus: thread start and stack teardown cost more than the work they
/// shared. `buri test` already prepares one program per job thread.
fn walk(
    program: &mut Program,
    own: &Dense<FuncIdx, Own>,
    graph: &Graph,
    live: &mut Live,
    i: FuncIdx,
    limit: usize,
) -> Walked {
    let mut walked = Walked {
        inlined: 0,
        folded: 0,
        moved: Vec::new(),
    };
    let func = program.funcs.get_mut(i);
    // Out of the table while it is walked, so it cannot paste itself.
    let Some(mut body) = func.take_body() else {
        return walked;
    };
    // A body that calls nothing inlinable would be walked to inline nothing.
    let left = own
        .get(i)
        .calls()
        .filter(|&(j, call)| graph.inlinable(own, i, j, call, None))
        .count();
    if left > 0 {
        let mut paste = Paste {
            locals: std::mem::take(&mut func.locals),
            program,
            own,
            graph,
            live,
            caller: i,
            limit,
            size: own.get(i).size,
            done: 0,
            left,
            walked: 0,
            moved: Vec::new(),
        };
        paste.expr(&mut body);
        crate::profile::work(crate::profile::Work::NodesWalkedForInlining, paste.walked);
        walked.inlined = paste.done;
        walked.moved = paste.moved;
        program.funcs.get_mut(i).locals = paste.locals;
    }
    // Inlining a constructor into a projection is what makes most of the
    // folding possible, so it runs after rather than before. A body nothing was
    // pasted into is still the body `own` measured, so where that found nothing
    // to fold the walk is skipped.
    if walked.inlined > 0 || own.get(i).folds {
        walked.folded = fold_expr(&mut body);
    }
    program.funcs.get_mut(i).set_body(body);
    walked
}

/// How many times each function is named in the program as it stands now,
/// part way through the pass.
///
/// Pasting a copy of a body names everything it names once more. These counts
/// follow that, so [`Paste`] knows when the call it is inlining is the last
/// thing that names its callee.
struct Live {
    calls: Dense<FuncIdx, usize>,
    refs: Dense<FuncIdx, usize>,
    /// A root of the program is reached without being named in a body.
    rooted: Dense<FuncIdx, bool>,
}

impl Live {
    fn of(program: &Program, own: &Dense<FuncIdx, Own>) -> Live {
        let mut rooted = program.funcs.map(|_| false);
        for r in crate::compiler::middle::dce::program_roots(program) {
            *rooted.get_mut(r) = true;
        }
        let mut live = Live {
            calls: own.map(|_| 0),
            refs: own.map(|_| 0),
            rooted,
        };
        for o in own.iter() {
            for &(j, call) in &o.edges {
                if call.is_call() {
                    *live.calls.get_mut(j) += 1;
                } else {
                    *live.refs.get_mut(j) += 1;
                }
            }
        }
        live
    }

    /// Whether `callee` is called once and named nowhere else.
    fn single(&self, callee: FuncIdx) -> bool {
        *self.calls.get(callee) == 1 && *self.refs.get(callee) == 0
    }

    /// Whether the one call left that names `callee` is the one being
    /// inlined. Its body can then be moved rather than copied: nothing else
    /// reaches the original, so `dce` would drop it straight after.
    fn last(&self, callee: FuncIdx) -> bool {
        self.single(callee) && !*self.rooted.get(callee)
    }

    /// Counts what a copied body names.
    fn copied(&mut self, body: &Expr) {
        typed::walk(body, &mut |e| match &e.kind {
            ExprKind::CallFunc { func, .. } => *self.calls.get_mut(*func) += 1,
            ExprKind::FuncRef(func) => *self.refs.get_mut(*func) += 1,
            _ => {}
        });
    }
}

/// One caller's walk in [`walk`]: what it pastes into, and how much.
struct Paste<'a> {
    program: &'a mut Program,
    own: &'a Dense<FuncIdx, Own>,
    graph: &'a Graph,
    live: &'a mut Live,
    caller: FuncIdx,
    locals: typed::Locals,
    limit: usize,
    /// The caller's size so far, pasted bodies included.
    size: usize,
    /// Calls inlined.
    done: usize,
    /// Calls to an inlinable function the walk has still to meet. The walk
    /// stops at the last one: a body pasted this round is not walked, so
    /// nothing after it can be inlined.
    left: usize,
    /// Nodes walked.
    walked: usize,
    /// The callees whose body was moved here rather than copied.
    moved: Vec<FuncIdx>,
}

impl Paste<'_> {
    fn expr(&mut self, e: &mut Expr) {
        self.walked += 1;
        // Children first, so a call that only becomes visible after its own
        // arguments are rewritten is still seen this round.
        typed::children_mut(e, &mut |child| {
            if self.left > 0 {
                self.expr(child);
            }
        });

        let ExprKind::CallFunc { func, args } = &mut e.kind else {
            return;
        };
        let callee = *func;
        if !self
            .graph
            .inlinable(self.own, self.caller, callee, Use::of(args), Some(args))
        {
            return;
        }
        self.left = self.left.saturating_sub(1);
        // The checker gave the call one argument per parameter.
        if self.size > self.limit {
            return;
        }
        // Copying a body and then dropping the original is most of what
        // inlining costs, so the last call to a function takes the body itself.
        let last = self.live.last(callee);
        let target = self.program.funcs.get_mut(callee);
        let Some(mut body) = (if last {
            target.take_body()
        } else {
            target.body().cloned()
        }) else {
            return;
        };
        *self.live.calls.get_mut(callee) -= 1;
        if last {
            self.moved.push(callee);
        } else {
            self.live.copied(&body);
        }
        let target = self.program.funcs.get(callee);

        // Every local of the callee is appended to the caller's table and
        // every reference to one shifted by where they landed. `LocalId` is an
        // index into that table (`typed::Body`), so nothing else can capture:
        // no two bindings can end up with the same id.
        let shift = self.locals.append(&target.locals);
        shift_expr(&mut body, &shift);

        // Each argument is bound in turn, before the body runs. That is
        // exactly what a call does, so evaluation order (SPEC 8.2) is
        // preserved without any reasoning about the arguments themselves —
        // and an argument used twice, or not at all, needs no special case.
        // The bindings that turn out to be unnecessary are removed later, by
        // the local cleanup in `javascript.rs`.
        let args = std::mem::take(args);
        let stmts: Vec<Stmt> = target
            .params
            .iter()
            .zip(args)
            .map(|(p, arg)| {
                let local = shift.of(*p);
                let span = arg.span;
                Stmt::Let {
                    pattern: typed::Pattern {
                        kind: PatKind::Bind { local, sub: None },
                        ty: arg.ty,
                        span,
                    },
                    value: arg,
                    span,
                }
            })
            .collect();

        self.size += self.own.get(callee).size;
        self.done += 1;
        e.kind = ExprKind::Block {
            stmts,
            tail: Some(Box::new(body)),
        };
    }
}

/// Every local id in an expression, moved to where `shift` put its table.
///
/// Shared with `tail_calls`, which appends a group member's locals to the
/// merged function's table for exactly the reason the inliner appends a
/// callee's to its caller's.
pub(crate) fn shift_expr(e: &mut Expr, shift: &Shift<LocalId>) {
    match &mut e.kind {
        ExprKind::Local(l) => *l = shift.of(*l),
        ExprKind::Lambda {
            params, captures, ..
        } => {
            params.iter_mut().for_each(|p| *p = shift.of(*p));
            captures.iter_mut().for_each(|c| *c = shift.of(*c));
        }
        _ => {}
    }
    // Patterns bind, so they carry ids too, and they are not sub-expressions.
    match &mut e.kind {
        ExprKind::Block { stmts, .. } => {
            for s in stmts.iter_mut() {
                if let Some((pattern, _)) = s.as_let_mut() {
                    shift_pattern(pattern, shift);
                }
            }
        }
        ExprKind::Match { arms, .. } => {
            for a in arms.iter_mut() {
                shift_pattern(&mut a.pattern, shift);
            }
        }
        _ => {}
    }
    typed::children_mut(e, &mut |child| shift_expr(child, shift));
}

fn shift_pattern(p: &mut typed::Pattern, shift: &Shift<LocalId>) {
    match &mut p.kind {
        PatKind::Bind { local, sub } => {
            *local = shift.of(*local);
            if let Some(s) = sub {
                shift_pattern(s, shift);
            }
        }
        PatKind::Tuple(ps) => ps.iter_mut().for_each(|p| shift_pattern(p, shift)),
        PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => fields
            .iter_mut()
            .for_each(|f| shift_pattern(&mut f.pattern, shift)),
        PatKind::Array { elems, rest, .. } => {
            elems.iter_mut().for_each(|p| shift_pattern(p, shift));
            if let typed::ArrayRest::Bound(l) = rest {
                *l = shift.of(*l);
            }
        }
        PatKind::Or(alts) => alts.iter_mut().for_each(|p| shift_pattern(p, shift)),
        _ => {}
    }
}

/// Every local id an expression mentions, for the tests below.
#[cfg(test)]
fn mentioned(e: &Expr, out: &mut std::collections::HashSet<u32>) {
    typed::walk(e, &mut |e| {
        if let ExprKind::Local(l) = &e.kind {
            out.insert(l.index() as u32);
        }
        if let ExprKind::Block { stmts, .. } = &e.kind {
            for s in stmts {
                if let Some((pattern, _)) = s.as_let() {
                    let mut b = Vec::new();
                    pattern.binds(&mut b);
                    out.extend(b.iter().map(|l| l.index() as u32));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::middle::func_id;
    use crate::compiler::middle::local_id;
    use crate::compiler::middle::monomorphize::ConShape;
    use crate::compiler::semantics::name::Name;
    use crate::compiler::semantics::types::{FieldId, Ty, TyConId};
    use crate::diagnostics::{FileId, Span};
    use std::collections::HashSet;

    fn span() -> Span {
        Span {
            file: FileId(0),
            start: 0,
            end: 0,
        }
    }

    fn e(kind: ExprKind) -> Expr {
        Expr::new(kind, Ty::ERROR, span())
    }

    fn local(i: u32) -> Expr {
        e(ExprKind::Local(local_id(i)))
    }

    fn func(symbol: &str, params: Vec<u32>, local_count: usize, body: Option<Expr>) -> Func {
        Func {
            symbol: symbol.to_string(),
            debug_name: symbol.to_string(),
            params: params.iter().map(|i| local_id(*i)).collect(),
            locals: (0..local_count)
                .map(|i| typed::Local {
                    name: Name::new(&format!("l{i}")),
                    ty: Ty::ERROR,
                    span: span(),
                })
                .collect(),
            kind: match body {
                Some(e) => crate::compiler::middle::monomorphize::FuncKind::Body(e),
                None => crate::compiler::middle::monomorphize::FuncKind::Unbuilt,
            },
            ret: Ty::ERROR,
            desc: None,
            env: false,
            span: span(),
        }
    }

    fn program(funcs: Vec<Func>) -> Program {
        Program {
            sites: Default::default(),
            funcs: funcs.into_iter().collect(),
            roots: crate::compiler::middle::monomorphize::ProgramRoots::Main(
                crate::compiler::middle::monomorphize::Root::assumed(func_id(0)),
            ),
            descriptors: Vec::new(),
            desc_modules: Vec::new(),
            desc_index: Default::default(),
            cell_equal: Default::default(),
            shapes: Default::default(),
            stylesheet: String::new(),
            inline_styles: false,
            inline_animations: false,
            icons: false,
            tooltips: false,
            drawings: false,
            themes: false,
            chunks: Vec::new(),
            hosted: Default::default(),
            instances: Default::default(),
            engine: Vec::new(),
            runtime_seeks: Vec::new(),
            verified: Default::default(),
        }
    }

    fn call(i: usize, args: Vec<Expr>) -> Expr {
        e(ExprKind::CallFunc {
            func: func_id(i as u32),
            args,
        })
    }

    /// `double(x) = x + x`, called once. The call becomes a block that binds
    /// the argument and then runs the body.
    #[test]
    fn a_small_body_replaces_its_call() {
        let double = func(
            "double",
            vec![0],
            1,
            Some(e(ExprKind::Prim {
                op: typed::PrimOp::Add,
                prim: crate::compiler::semantics::types::Prim::I64,
                args: Box::new([local(0), local(0)]),
            })),
        );
        let main = func("main", vec![0], 1, Some(call(1, vec![local(0)])));
        let mut p = program(vec![main, double]);

        let stats = run(&mut p);
        assert!(stats.inlined >= 1, "nothing was inlined");
        let body = p.funcs.as_slice()[0].body().unwrap();
        assert!(
            matches!(body.kind, ExprKind::Block { .. }),
            "the call did not become a block: {:?}",
            body.kind
        );
    }

    /// Every local the callee had must land on a fresh id in the caller, or
    /// two bindings would share one slot.
    #[test]
    fn inlining_moves_every_local_to_a_fresh_slot() {
        // `id(a) = a`, with one local of its own.
        let callee = func("id", vec![0], 2, Some(local(0)));
        // The caller already has three locals, so the callee's must not be
        // 0 and 1 any more.
        let main = func("main", vec![0], 3, Some(call(1, vec![local(2)])));
        let mut p = program(vec![main, callee]);

        run(&mut p);
        assert_eq!(
            p.funcs.as_slice()[0].locals.len(),
            5,
            "the callee's locals were not appended"
        );

        let mut ids = HashSet::new();
        mentioned(p.funcs.as_slice()[0].body().unwrap(), &mut ids);
        assert!(
            ids.iter()
                .all(|i| (*i as usize) < p.funcs.as_slice()[0].locals.len()),
            "an id escaped the caller's table: {ids:?}"
        );
        // The callee's parameter is now slot 3, not slot 0.
        assert!(
            ids.contains(&3),
            "the callee's parameter was not shifted: {ids:?}"
        );
    }

    /// `?` compiles to a `return` in the enclosing function, so a body holding
    /// one would return from its caller if pasted there. This is a soundness
    /// condition, not a heuristic.
    #[test]
    fn a_body_containing_a_question_mark_is_never_inlined() {
        let risky = func(
            "risky",
            vec![0],
            1,
            Some(e(ExprKind::Try {
                base: Box::new(local(0)),
                kind: typed::OptionOrResult::Result,
            })),
        );
        let main = func("main", vec![0], 1, Some(call(1, vec![local(0)])));
        let mut p = program(vec![main, risky]);

        let stats = run(&mut p);
        assert_eq!(stats.inlined, 0, "a body with `?` was inlined");
    }

    #[test]
    fn a_self_recursive_function_is_never_inlined() {
        let loopy = func("loopy", vec![0], 1, Some(call(1, vec![local(0)])));
        let main = func("main", vec![0], 1, Some(call(1, vec![local(0)])));
        let mut p = program(vec![main, loopy]);

        let stats = run(&mut p);
        assert_eq!(stats.inlined, 0, "a self-recursive function was inlined");
    }

    #[test]
    fn a_mutually_recursive_pair_is_never_inlined() {
        let a = func("a", vec![0], 1, Some(call(2, vec![local(0)])));
        let b = func("b", vec![0], 1, Some(call(1, vec![local(0)])));
        let main = func("main", vec![0], 1, Some(call(1, vec![local(0)])));
        let mut p = program(vec![main, a, b]);

        let stats = run(&mut p);
        assert_eq!(stats.inlined, 0, "a member of a cycle was inlined");
    }

    /// `helper` has two callers and is more than trivial, so only the one that
    /// hands it its own answer, the recursive `rebuild`, takes its body: all
    /// three return `Tree`, whose one variant holds a `Tree`. Returning a type
    /// that boxes nothing, `rebuild` keeps its call.
    #[test]
    fn a_body_called_with_its_callers_answer_is_inlined_there_only() {
        let tree_id = {
            let table: Dense<TyConId, ()> = std::iter::once(()).collect();
            table.ids().last().expect("one constructor")
        };
        let tree = Ty::con(tree_id, []);
        let programs = |ret: Ty| {
            let helper = func(
                "helper",
                vec![0],
                1,
                Some(e(ExprKind::Tuple(vec![local(0); 7]))),
            );
            let rebuild = func(
                "rebuild",
                vec![0],
                1,
                Some(call(2, vec![call(1, vec![local(0)])])),
            );
            let main = func(
                "main",
                vec![0],
                1,
                Some(e(ExprKind::Tuple(vec![
                    call(1, vec![local(0)]),
                    call(2, vec![local(0)]),
                ]))),
            );
            let mut p = program(vec![main, rebuild, helper]);
            std::sync::Arc::make_mut(&mut p.shapes).cons = vec![ConShape::Enum(vec![tree])];
            for f in p.funcs.iter_mut() {
                f.ret = ret;
            }
            p
        };
        assert_eq!(
            run(&mut programs(Ty::ERROR)).inlined,
            0,
            "a type that boxes nothing"
        );

        let mut p = programs(tree);
        assert_eq!(run(&mut p).inlined, 1);
        let calls = |f: usize| {
            let mut callees = Vec::new();
            typed::walk(p.funcs.as_slice()[f].body().unwrap(), &mut |e| {
                if let ExprKind::CallFunc { func, .. } = &e.kind {
                    callees.push(*func);
                }
            });
            callees
        };
        assert_eq!(calls(1), vec![func_id(1)], "rebuild still calls helper");
        assert_eq!(calls(0), vec![func_id(1), func_id(2)], "main took helper");
    }

    /// `Program::entry` and `TestEntry::func` are slot indices, so a pass that
    /// compacted `funcs` would silently retarget them.
    #[test]
    fn the_function_table_keeps_its_shape() {
        let unused = func("unused", vec![0], 1, Some(local(0)));
        let main = func("main", vec![0], 1, Some(call(1, vec![local(0)])));
        let mut p = program(vec![main, unused]);
        let before: Vec<String> = p.funcs.iter().map(|f| f.symbol.clone()).collect();

        run(&mut p);
        let after: Vec<String> = p.funcs.iter().map(|f| f.symbol.clone()).collect();
        assert_eq!(before, after);
        assert!(matches!(
            p.roots,
            crate::compiler::middle::monomorphize::ProgramRoots::Main(f) if f.func() == func_id(0)
        ));
    }

    /// A body is moved into its last caller rather than copied, and only
    /// when nothing else reaches the function: a root, such as a reactive
    /// cell's comparison, keeps its own.
    #[test]
    fn the_last_call_takes_the_body_unless_the_function_is_a_root() {
        let body = || {
            e(ExprKind::Prim {
                op: typed::PrimOp::Add,
                prim: crate::compiler::semantics::types::Prim::I64,
                args: Box::new([local(0), local(0)]),
            })
        };
        let main = func(
            "main",
            vec![0],
            1,
            Some(e(ExprKind::Tuple(vec![
                call(1, vec![local(0)]),
                call(2, vec![local(0)]),
            ]))),
        );
        let mut p = program(vec![
            main,
            func("moved", vec![0], 1, Some(body())),
            func("rooted", vec![0], 1, Some(body())),
        ]);
        p.cell_equal.insert(Ty::ERROR, func_id(2));

        assert_eq!(run(&mut p).inlined, 2);
        assert!(
            p.funcs.as_slice()[1].body().is_none(),
            "the body was copied"
        );
        assert!(
            p.funcs.as_slice()[2].body().is_some(),
            "a root lost its body"
        );
    }

    /// `heavy` has one call, in `wrap`, a trivial wrapper that `one` and
    /// `two` both call. Every function ends up the same however the function
    /// table is ordered: `heavy` is inlined into `wrap`, `wrap` with it into
    /// `one` and `two`, and those into `main`.
    #[test]
    fn a_function_ends_up_the_same_however_the_table_is_ordered() {
        let add = |a: Expr, b: Expr| {
            e(ExprKind::Prim {
                op: typed::PrimOp::Add,
                prim: crate::compiler::semantics::types::Prim::I64,
                args: Box::new([a, b]),
            })
        };
        let heavy = || Some(add(add(local(0), local(0)), add(local(0), local(0))));
        // Each function's adds and calls, by name.
        let shape = |p: &Program| {
            let mut out: Vec<(String, usize, usize)> = p
                .funcs
                .iter()
                .map(|f| {
                    let (mut adds, mut calls) = (0, 0);
                    if let Some(b) = f.body() {
                        typed::walk(b, &mut |e| match e.kind {
                            ExprKind::Prim { .. } => adds += 1,
                            ExprKind::CallFunc { .. } => calls += 1,
                            _ => {}
                        });
                    }
                    (f.symbol.clone(), adds, calls)
                })
                .collect();
            out.sort();
            out
        };
        let main = || {
            let calls = vec![
                call(2, vec![local(0)]),
                call(2, vec![local(0)]),
                call(3, vec![local(0)]),
                call(3, vec![local(0)]),
            ];
            func("main", vec![0], 1, Some(tuple(calls)))
        };
        let wrap = |heavy: usize| func("wrap", vec![0], 1, Some(call(heavy, vec![local(0)])));
        let user = |name: &str, wrap: usize| {
            let body = add(add(call(wrap, vec![local(0)]), local(0)), local(0));
            func(name, vec![0], 1, Some(body))
        };
        let mut first = program(vec![
            main(),
            wrap(4),
            user("one", 1),
            user("two", 1),
            func("heavy", vec![0], 1, heavy()),
        ]);
        let mut second = program(vec![
            main(),
            func("heavy", vec![0], 1, heavy()),
            user("one", 4),
            user("two", 4),
            wrap(1),
        ]);
        run(&mut first);
        run(&mut second);
        assert_eq!(shape(&first), shape(&second));
        let main = shape(&first)
            .into_iter()
            .find(|(name, ..)| name == "main")
            .unwrap();
        assert_eq!(main, ("main".to_string(), 20, 0), "a call was left");
    }

    fn tuple(xs: Vec<Expr>) -> Expr {
        e(ExprKind::Tuple(xs))
    }

    fn int(v: u128) -> Expr {
        e(ExprKind::Int(typed::Magnitude::new(v), false))
    }

    /// What inlining a one-line accessor leaves behind.
    #[test]
    fn a_field_read_out_of_the_value_being_built_is_that_field() {
        let mut x = e(ExprKind::TupleIndex {
            base: Box::new(tuple(vec![int(1), int(2)])),
            index: FieldId::declared(1),
        });
        assert_eq!(fold_expr(&mut x), 1);
        assert!(
            matches!(x.kind, ExprKind::Int(m, false) if m.get() == 2),
            "{:?}",
            x.kind
        );
    }

    /// The field being stepped over has to have nothing to do: a call there is
    /// work the program asked for.
    #[test]
    fn a_field_read_past_a_call_is_left_alone() {
        let mut x = e(ExprKind::TupleIndex {
            base: Box::new(tuple(vec![call(1, vec![]), int(2)])),
            index: FieldId::declared(1),
        });
        assert_eq!(fold_expr(&mut x), 0);
        assert!(matches!(x.kind, ExprKind::TupleIndex { .. }));
    }

    #[test]
    fn a_constant_condition_keeps_only_its_branch() {
        let mut x = e(ExprKind::If {
            cond: Box::new(e(ExprKind::Bool(false))),
            then: Box::new(int(1)),
            else_: Box::new(int(2)),
        });
        assert_eq!(fold_expr(&mut x), 1);
        assert!(matches!(x.kind, ExprKind::Int(m, false) if m.get() == 2));
    }

    #[test]
    fn a_block_that_binds_nothing_is_its_tail() {
        let mut x = e(ExprKind::Block {
            stmts: Vec::new(),
            tail: Some(Box::new(int(7))),
        });
        assert_eq!(fold_expr(&mut x), 1);
        assert!(matches!(x.kind, ExprKind::Int(m, false) if m.get() == 7));
    }
}
