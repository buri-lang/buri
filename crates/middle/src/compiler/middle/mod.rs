//! The middle end: everything between the front end and a backend.
//!
//! This was `transform/`, and the rename is the point rather than a tidy-up. A
//! `transform` module is a place passes go; a middle end is the half of a
//! compiler between type checking and code generation, and it holds things
//! that are not transformations of anything — the value model (`layout`) is a
//! table, and `ir` is a representation.
//!
//! # Two layers
//!
//! **Layer A — the tree.** `monomorphize` through `closures`, operating on
//! `typed::Expr` bodies. *Every* backend consumes this. It is whole-program:
//! monomorphization makes the call graph exact, so a decision taken here is a
//! fact rather than an estimate.
//!
//! **Layer B — the CFG.** [`ir`], a per-function control-flow graph of basic
//! blocks with block parameters, produced by [`lower`]. Only the native
//! backends consume it. JavaScript deliberately does not get one: going from a
//! CFG back to structured JavaScript needs a relooper, and a relooper would
//! turn a backend that prints readable code into one that prints a state
//! machine, for no gain — everything JavaScript needs from the shared work is
//! in layer A.
//!
//! ```text
//! monomorphize -> inline -> resume_skip -> dce -> tail_calls -> decision -> chunks
//!                                                              |
//!                 +--------------------------------------------+
//!                 |                                 |
//!                js       derives -> fuse -> closures -> forward -> rc -> layout -> lower -> ir
//!                                                                                          |
//!                                                                        +-----------------+-------------+
//!                                                                        |                               |
//!                                                                    stencil                            llvm
//! ```
//!
//! The branch is real: closure conversion is a *pessimisation* in JavaScript,
//! where an arrow function closing over its scope is exactly what the engine
//! wants, so the JS backend is handed the tree before `closures` runs and the
//! native backends after it. `derives` is on the native branch only —
//! JavaScript walks a type descriptor at run time — and `fuse` is there too so
//! that the unfused JavaScript stays the reference the agreement tests compare
//! both natives against (`fuse.rs`'s header).
//!
//! `rc` is the one that is on both, and it is on them for different halves of
//! itself. The native branch runs it here for the whole thing. The JavaScript
//! backend calls `rc::sharing` for itself, out of `backend::js::generate`,
//! and reads only where a *second reference* comes into existence: a garbage
//! collector needs no releases, and what it cannot supply is the `rc == 1` test
//! an in-place update asks.
//!
//! # The module list is deliberately complete
//!
//! Every module of the middle end is declared here, in one list, so the
//! pipeline above can be read against it: a pass no arrow mentions, or an arrow
//! with no module behind it, is visible from this file alone.

pub mod arm_consts;
pub mod cert;
pub mod chunks;
pub mod closures;
pub mod coverage;
pub mod dce;
pub mod decision;
pub mod derives;
pub mod edge_values;
pub mod elements;
pub mod empty_jumps;
pub mod flags;
pub mod forward;
pub mod fuse;
pub mod inline;
pub mod ir;
pub mod keys;
pub mod known_calls;
pub mod known_fns;
pub mod known_tags;
pub mod layout;
pub mod lower;
pub mod monomorphize;
pub mod narrow;
pub mod pairs;
pub mod ranges;
pub mod rc;
pub mod read_first;
pub mod resume_skip;
pub mod slices;
pub mod split;
pub mod steps;
pub mod streams;
pub mod tail_calls;
pub mod unboxes;
pub mod vacate;

use crate::compiler::middle::monomorphize::Program;
use crate::compiler::semantics::layered::{Dense, DenseId};
use crate::compiler::semantics::typed;
use crate::compiler::semantics::types::FuncIdx;

/// What the shared half of the middle end is allowed to do.
#[derive(Default)]
pub struct Options {
    /// Whether this artifact can have chunks beside it.
    ///
    /// `false` is the answer for a native build, which is one file, and it is
    /// the default because every caller that is not building a JavaScript
    /// artifact wants `core/lazy`'s `load` to be the identity it promises.
    pub split_lazy: bool,
}

/// Makes each function [`Program::engine`] names the runtime function of its
/// key, for a JavaScript build: the engine answers it itself.
///
/// Before [`run`], so no body is inlined anywhere first, and dead-code
/// elimination then drops the tables only those bodies read.
pub fn use_engine(program: &mut Program) {
    for (slot, key) in std::mem::take(&mut program.engine) {
        program.funcs.get_mut(slot).kind = monomorphize::FuncKind::Intrinsic(key);
    }
}

/// Makes `core/orderedmap`'s `seek` at keys the runtime can compare the
/// runtime's scan of a node ([`Program::runtime_seeks`]), for a native build.
/// A debug build runs the body a step at a time through the frame, where the
/// runtime scans the node in one native loop. A release build inlines the
/// body where it compares `Int`s, which a call would only cost, so `release`
/// keeps the scans of `Str`s alone: their comparisons are calls either way.
///
/// Before [`run`], so the body is inlined nowhere first.
pub fn use_runtime_seeks(program: &mut Program, release: bool) {
    for (slot, key) in std::mem::take(&mut program.runtime_seeks) {
        if !release || matches!(key.as_str(), "orderedmap.seekStr" | "orderedmap.seekStrs") {
            program.funcs.get_mut(slot).kind = monomorphize::FuncKind::Intrinsic(key);
        }
    }
}

/// Layer A: the passes every backend's input has been through.
///
/// Called once per compilation, on the monomorphized program, before any
/// backend sees it. Returning nothing and mutating in place is deliberate:
/// function indices never move (`inline.rs`'s own invariant), and a pipeline
/// that returned a new `Program` would make that promise harder to keep than
/// to state.
pub fn run(program: &mut Program, opts: &Options) {
    inline::run(program);
    resume_skip::run(program);
    // Inlining creates *new* dead functions — a body inlined at its single
    // call site leaves the original unreachable — so reachability is
    // recomputed after it rather than only at monomorphization.
    let decides = dce::run(program);
    // `tail_calls` and `decision` are decisions about the *program*, not about
    // an emitter, which is why they run here for every backend rather than
    // inside the one that has them today.
    tail_calls::rewrite(program);
    decision::run(program, &decides);
    // Last, because a chunk is a partition of the functions there *are*: an
    // inlined body, a dropped one and a merged tail-call group all move the
    // line this pass draws.
    chunks::run(program, opts.split_lazy);
    #[cfg(debug_assertions)]
    cert::verify_program(program, "`middle::run`", true);
}

/// The extra passes the native branch runs, after [`run`] and before
/// [`lower`].
///
/// Separate from [`run`] because JavaScript must not run them: `derives`
/// replaces a run-time descriptor walk that JavaScript wants, `closures`
/// replaces lexical capture that JavaScript already has, and `fuse` deletes an
/// intermediate list whose cost is `malloc` plus a copy here and a bump pointer
/// in a nursery there — while leaving JavaScript as the unfused reference the
/// agreement tests compare both natives against (`fuse.rs`'s header).
///
/// **The `rc` analysis is returned rather than dropped.** `rc` is an analysis —
/// `rc::analyze` takes the program by shared reference — and the plan it produces
/// is exactly what [`lower::run`] recomputes for itself a moment later. Computing it here and throwing it away was a whole-program
/// ownership, purity and placement analysis run twice per native build, 55 ms
/// of it at a hundred thousand lines. The pipeline in this module's header is
/// unchanged; `rc` still runs between `closures` and `lower`, and it runs
/// *there*, on the program in exactly the state `lower` will see, because
/// nothing between here and the backend takes the program by `&mut`.
///
/// Its whole-program half, the fixpoints, runs here. The per-function half
/// runs in [`Planned::plan`], for the functions the build still has to lower.
pub fn native(program: &mut Program) -> Planned {
    derive(program, true);
    native_except(
        program,
        &mut rc::Fixed::default(),
        Replays::default(),
        &[],
        false,
    )
}

/// The first of [`native`]'s passes, and the last whose output depends on
/// more than the function it runs on.
///
/// `derives` names what it mints after the first type to reach it, so another
/// program can name the same function differently, and `ranges` copies a
/// function for the callers that hand it a `list.range`. Every pass after it
/// changes only the function it runs on, and what that function mints into
/// its own codegen unit, so a function's state here is the whole of what the
/// rest of [`native`] makes of it ([`keys`]).
///
/// `release` says the build is a release one. Only those copy a function for
/// the functions its callers pass it ([`known_fns`]): a copy is a body more to
/// lower, which costs a debug build more than its direct calls save.
pub fn derive(program: &mut Program, release: bool) {
    let minted = program.funcs.len();
    derives::run(program);
    tail_calls::rewrite_minted(program, minted);
    // After `tail_calls`, whose loops a copy keeps, and before `fuse`, which
    // fuses each chain the copy's ranges are the lists of.
    ranges::run(program);
    // After `ranges`, for its reason, and before `fuse` and `closures`, so a
    // fold's step is still a lambda to write out in each copy.
    streams::run(program);
    // After `ranges`, whose copies pass a function on like any other body,
    // and before `closures`, after which `known_calls` makes the calls
    // through a copy's function direct.
    if release {
        known_fns::run(program);
    }
    // `derives` is the one pass past monomorphization that mints symbols, so
    // the one-symbol claim is asked again now that every minter has run.
    monomorphize::assert_one_symbol_per_function(program.funcs.as_slice(), "`derives::run`");
}

/// What fusing and lifting lambdas minted from one function's body, in a
/// program that made the function: each minted function without its body,
/// with its `rc` answers, in the order it was minted.
#[derive(Default)]
pub struct Replay {
    pub fused: Vec<(monomorphize::Func, rc::Summary)>,
    pub lifted: Vec<(monomorphize::Func, rc::Summary)>,
}

/// A [`Replay`] for each function in `fixed` that minted anything.
pub type Replays = crate::hash::Map<FuncIdx, Replay>;

/// The rest of [`native`], after [`derive`], for every function but those in
/// `fixed`.
///
/// A function in `fixed` keeps the body it came in with, and `rc` takes its
/// answers from `fixed` rather than from that body. It is for a function the
/// build already has the code of: no pass after [`derive`] reads another
/// function's body, so the others come out as they would have.
///
/// What such a function minted where another program made it is minted from
/// `replay` instead, in the place in the table the passes would have minted
/// it, and goes in `fixed` with its answers.
///
/// `valued` names functions used as values ([`keys::functions`]), which
/// `rc` can't see in the bodies of those in `fixed`. `shared` says
/// the build shares units between programs, where a function's answers must
/// follow from its key alone ([`rc::answers`]).
pub fn native_except(
    program: &mut Program,
    fixed: &mut rc::Fixed,
    replay: Replays,
    valued: &[FuncIdx],
    shared: bool,
) -> Planned {
    // Out of the table while the passes run, so that each pass, which skips a
    // function with no body, skips these.
    let mut kept: Vec<(FuncIdx, typed::Expr)> = fixed
        .keys()
        .filter_map(|&i| Some((i, program.funcs.get_mut(i).take_body()?)))
        .collect();
    let (mut fused, mut lifted) = (Minting::new(false), Minting::new(true));
    for (i, r) in replay {
        fused.replay.insert(i, r.fused);
        lifted.replay.insert(i, r.lifted);
    }
    // After `derives` so that a generated body's own combinator chains fuse,
    // and before `closures` because fusion composes the *lambdas* and
    // `closures` is what turns a lambda into a lifted function.
    fuse::run(program, &mut fused);
    let (calls_value, steps) = closures::run(program, &mut lifted);
    let mut minted = fused.minted;
    minted.append(&mut lifted.minted);
    fixed.extend(fused.replayed.into_iter().chain(lifted.replayed));
    // Right after `closures`, which is what makes a lambda a function a call
    // can name, and before `rc`, which then infers a known lambda's captures
    // like any other parameters.
    known_calls::run(program, &calls_value, steps);
    // After `closures`, so a name it forwards is never read from a lambda's
    // body, and before `rc`, whose moves out of a dying update see a field
    // read where the program read a name for it.
    forward::run(program);
    // After `forward`, which would put a field read back where this names
    // the key, and before `rc`, which the rewrite is for.
    vacate::run(program);
    // One classifier for these and the analysis, built once: no pass from
    // here on adds a type it reads. The two rewrites share it, so what they
    // asked is answered for the passes after them too.
    let mut counted = rc::Syntactic::new(program);
    // After `vacate`, whose rewrite reads a field where this would name it,
    // and before `rc`, which the pieces it names are for.
    split::run(program, &mut counted);
    // After `split`, which names a list a record held, and before
    // `lend_gets`, which would make the read an index.
    elements::run(program, &mut counted);
    // Before `rc`, which lends a projection and retains what a call answers,
    // and finds a list's last reference where a read moved first no longer
    // follows it.
    lower::lend_gets(program, &mut counted);
    // The last thing before the analysis, because it is the analysis's own
    // precondition rather than a transformation anybody else wants: a value a
    // `let` pattern skips over has no name, and `rc`'s plan can only release
    // what it can name. `rc::name_discards` is where the argument is.
    //
    // Naming a discard adds patterns and locals, neither of which the
    // classifier reads. An answer is the same whoever asked first, so each
    // clone answers as a classifier of its own would.
    rc::name_discards(program, &mut counted.clone());
    let answers = rc::answers(
        program,
        &mut counted.clone(),
        &rc::Options::default(),
        fixed,
        valued,
        shared,
    );
    // Verify closure-converted functions before restoring `kept` (cached shared
    // units whose bodies were intentionally skipped by `fuse` and `closures`).
    #[cfg(debug_assertions)]
    cert::verify_program(program, "`middle::native_except`", false);
    // Back, because lowering a caller reads how many loop entries it has.
    for (i, body) in kept.drain(..) {
        program.funcs.get_mut(i).set_body(body);
    }
    Planned {
        answers,
        counted,
        minted,
    }
}

/// What one of the two passes that mint, `fuse` and `closures`, minted from
/// each function, and what it mints from [`Replays`] in a function's place.
#[derive(Default)]
pub struct Minting {
    /// Whether the pass is `closures`.
    lifted: bool,
    replay: crate::hash::Map<FuncIdx, Vec<(monomorphize::Func, rc::Summary)>>,
    /// Each function minted, after the one it was minted from, in order.
    minted: Vec<(FuncIdx, FuncIdx, bool)>,
    /// Each function minted from `replay`, with its answers.
    replayed: Vec<(FuncIdx, rc::Summary)>,
}

impl Minting {
    fn new(lifted: bool) -> Minting {
        Minting {
            lifted,
            ..Minting::default()
        }
    }

    /// Mints what `replay` has for function `i`, before the pass reaches it.
    pub fn replay(&mut self, i: FuncIdx, funcs: &mut Dense<FuncIdx, monomorphize::Func>) {
        if self.replay.is_empty() {
            return;
        }
        if let Some(children) = self.replay.remove(&i) {
            let start = funcs.len();
            for (func, summary) in children {
                self.replayed.push((funcs.push(func), summary));
            }
            self.minted_from(i, start, funcs);
        }
    }

    /// Notes each function in `funcs` from `start` on as minted from `i`.
    pub fn minted_from(
        &mut self,
        i: FuncIdx,
        start: usize,
        funcs: &Dense<FuncIdx, monomorphize::Func>,
    ) {
        let lifted = self.lifted;
        self.minted
            .extend(funcs.ids_from(start).map(|f| (i, f, lifted)));
    }
}

/// [`native`]'s `rc` analysis, before its per-function half.
pub struct Planned {
    pub answers: rc::Answers,
    counted: rc::Syntactic,
    /// Each function `fuse` and `closures` minted, after the function it was
    /// minted from and with whether `closures` minted it, in the order they
    /// minted them.
    pub minted: Vec<(FuncIdx, FuncIdx, bool)>,
}

impl Planned {
    /// The plan, with the sites of every function `scan` answers true for, as
    /// [`rc::Answers::plan`] has it.
    pub fn plan(&self, program: &Program, scan: &(dyn Fn(FuncIdx) -> bool + Sync)) -> rc::Plan {
        self.answers
            .plan(program, &self.counted, &rc::Options::default(), scan)
    }
}

/// What Tarjan's algorithm needs to know about one node, as one row rather than
/// three vectors that had to stay the same length.
#[derive(Clone, Copy)]
struct Node {
    /// The order the node was first reached in, or `usize::MAX` before that.
    index: usize,
    /// The lowest `index` reachable from it without leaving the current stack.
    low: usize,
    on_stack: bool,
    /// How deep the stack was when the node was pushed, so its component is
    /// everything from there up.
    depth: usize,
}

/// The strongly connected components of a graph given as an adjacency list.
///
/// Two passes want the same answer and want it for the same reason: a cycle in
/// the call graph is a body the inliner must not paste into itself
/// (`inline`), and a cycle in the *tail*-call graph is a group that has to be
/// merged into one dispatching function (`tail_calls`). They had a copy each,
/// which is two chances to get an iterative Tarjan subtly wrong.
///
/// Iterative rather than recursive so a deep graph cannot exhaust the stack.
/// Each group is sorted, and the groups come out in a deterministic order,
/// because build output is compared byte for byte
/// (`two_checkouts_of_one_tree_build_identical_bytes`).
///
/// The nodes are the ids the table minted, so every edge names one.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "the counter and the edge cursor are bounded by the node and edge counts of a graph already held in memory"
)]
fn strongly_connected<I: DenseId + Ord>(edges: &Dense<I, Vec<I>>) -> Components<I> {
    let mut nodes: Dense<I, Node> = edges.map(|_| Node {
        index: usize::MAX,
        low: 0,
        on_stack: false,
        depth: 0,
    });
    let mut stack: Vec<I> = Vec::new();
    let mut next = 0usize;
    let mut out = Components {
        members: Vec::with_capacity(edges.len()),
        ends: Vec::new(),
    };
    // (node, how many of its edges have been taken)
    let mut work: Vec<(I, usize)> = Vec::new();

    for root in edges.ids() {
        if nodes.get(root).index != usize::MAX {
            continue;
        }
        work.push((root, 0));
        while let Some((v, taken)) = work.pop() {
            if taken == 0 {
                *nodes.get_mut(v) = Node {
                    index: next,
                    low: next,
                    on_stack: true,
                    depth: stack.len(),
                };
                next += 1;
                stack.push(v);
            }

            // `low` is accumulated in a local and written back once, so that
            // reading a successor's row and updating this one do not overlap.
            let Node {
                index,
                mut low,
                depth,
                ..
            } = *nodes.get(v);
            let mut descended = false;
            for (k, &w) in edges.get(v).iter().enumerate().skip(taken) {
                let succ = *nodes.get(w);
                if succ.index == usize::MAX {
                    work.push((v, k + 1));
                    work.push((w, 0));
                    descended = true;
                    break;
                } else if succ.on_stack {
                    low = low.min(succ.index);
                }
            }
            nodes.get_mut(v).low = low;
            if descended {
                continue;
            }

            if low == index {
                let start = out.members.len();
                for w in stack.drain(depth..) {
                    nodes.get_mut(w).on_stack = false;
                    out.members.push(w);
                }
                out.members.split_at_mut(start).1.sort_unstable();
                out.ends.push(out.members.len());
            }
            if let Some(&(parent, _)) = work.last() {
                let row = nodes.get_mut(parent);
                row.low = row.low.min(low);
            }
        }
    }
    out
}

/// The strongly connected components of a graph, each sorted, in the order
/// Tarjan's algorithm finishes them: callees first.
///
/// One flat list of members and where each component ends, rather than a
/// `Vec` per component: most components are a single function.
pub(crate) struct Components<I> {
    members: Vec<I>,
    ends: Vec<usize>,
}

impl<I> Components<I> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &[I]> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let group = self.members.get(start..end).unwrap_or_default();
            start = end;
            group
        })
    }
}

/// The id a function's table mints for its local at `i`, for tests that write
/// a body by hand.
#[cfg(test)]
pub(crate) fn local_id(i: u32) -> crate::compiler::semantics::types::LocalId {
    use crate::compiler::semantics::layered::Dense;
    let table: Dense<_, ()> = std::iter::repeat_n((), i as usize + 1).collect();
    table.ids().last().expect("the table holds `i + 1` locals")
}

/// The id a program's table mints for its function at `i`, for tests that
/// write a program by hand.
#[cfg(test)]
pub(crate) fn func_id(i: u32) -> crate::compiler::semantics::types::FuncIdx {
    use crate::compiler::semantics::layered::Dense;
    let table: Dense<_, ()> = std::iter::repeat_n((), i as usize + 1).collect();
    table
        .ids()
        .last()
        .expect("the table holds `i + 1` functions")
}

#[cfg(test)]
mod tests {
    use super::{func_id, strongly_connected};
    use crate::compiler::semantics::layered::Dense;
    use crate::compiler::semantics::types::FuncIdx;

    /// The components of a graph written as rows of node numbers, as rows of
    /// node numbers.
    fn components(rows: &[&[u32]]) -> Vec<Vec<usize>> {
        let edges: Dense<FuncIdx, Vec<FuncIdx>> = rows
            .iter()
            .map(|row| row.iter().map(|&n| func_id(n)).collect())
            .collect();
        strongly_connected(&edges)
            .iter()
            .map(|group| group.iter().map(|f| f.index()).collect())
            .collect()
    }

    #[test]
    fn cycles_are_found_and_singletons_are_not_called_recursive() {
        // 0 -> 1 -> 2 -> 1, and 3 alone.
        let mut groups = components(&[&[1], &[2], &[1], &[]]);
        groups.sort();
        let cycles: Vec<Vec<usize>> = groups.into_iter().filter(|g| g.len() > 1).collect();
        assert_eq!(cycles, vec![vec![1, 2]]);
    }

    #[test]
    fn finds_self_loops_and_groups() {
        // 0 -> 0 (self), 1 <-> 2 (group), 3 -> 1 (not in a cycle)
        let sccs = components(&[&[0], &[2], &[1], &[1]]);
        // Three components: {0}, {3}, and the pair {1, 2}.
        let mut sizes: Vec<usize> = sccs.iter().map(|s| s.len()).collect();
        sizes.sort();
        assert_eq!(sizes, vec![1, 1, 2]);
        let pair = sccs.iter().find(|s| s.len() == 2).unwrap();
        assert_eq!(pair, &vec![1, 2]);
    }

    #[test]
    fn a_chain_is_not_a_cycle() {
        let sccs = components(&[&[1], &[2], &[]]);
        assert!(sccs.iter().all(|s| s.len() == 1));
    }

    #[test]
    fn components_come_out_callees_first() {
        // 0 -> 1 -> {2 <-> 3}: the pair finishes first, then 1, then 0.
        let sccs = components(&[&[1], &[2], &[3], &[2]]);
        assert_eq!(sccs, vec![vec![2, 3], vec![1], vec![0]]);
    }
}
