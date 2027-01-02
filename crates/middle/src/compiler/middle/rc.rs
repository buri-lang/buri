//! Reference counting: own/borrow inference and elision.
//!
//! Non-atomic reference counting with static elision, over a size-class
//! allocator. Non-atomic because the language has no threads, which is a
//! language decision this pass gets to spend rather than one it has to defend.
//!
//! # The count is non-atomic *per block*, not per program
//!
//! That sentence is still true of every program this toolchain compiles, and
//! it is no longer true by construction. Since G2 an `incref` and a `decref`
//! are each **two** counts behind one branch: bit 63 of the block's `cap`
//! (`layout::CAP_SHARED_FLAG`) says the block may be reached from more than
//! one thread, and it chooses the atomic form. Both backends open-code the
//! fork — `backend/llvm/emit.rs::fork_on_shared`, and the three reference
//! stencils in `backend/stencil/sources.rs::memory` — and `cli/runtime`'s own
//! `buri_rt_incref`/`buri_rt_decref` take it too, so a block reached from a
//! generic path is counted the same way as one reached from emitted code.
//!
//! **G3 sets the bit, and this pass is what decides.** [`crosses_tasks`] asks
//! one question of the whole program — *can any value of it come to be
//! reachable from a second thread* — and [`Plan::crosses_tasks`] carries the
//! answer to `ir::Program`, to both native backends, and into `main` as a call
//! to `buri_rt_values_may_cross_tasks`. A program that says so marks **every
//! block it allocates**; a program that does not marks none and is bit for bit
//! the program it was before track G.
//!
//! ## Why the whole program, and not [`sharing`]
//!
//! [`sharing`] computes *where a second reference to a value comes into
//! existence*, which reads like the same question and is not. It is a question
//! about **sites** — where an `incref` goes — and the mark is a question about
//! **blocks**, and specifically about a transitive closure of them: a `[Str]`
//! handed to a step is a block whose *elements* the step counts, and a `Str`
//! inside a closure's environment is a block two threads count. So a mark
//! derived from a call site has to be a deep, type-directed walk of everything
//! reachable from the arguments — `Helper::Walk`'s shape, which G5
//! generalised to take a copy operation — and a *shallow* one is precisely the
//! under-count to avoid:
//!
//! > **An over-set bit costs one copy.** … **An under-counted reference is a
//! > silent aliasing bug** — two names for a list, one of them written
//! > through, and a wrong answer with no crash to find it by.
//!
//! The whole-program answer is the over-set end of that asymmetry, and it is
//! sound by construction rather than by audit: a value reaches a thread by a
//! route this compiler cannot see — the runtime's own blocks, a `Str` built
//! inside `host.rs`, whatever an FFI hands in one day — and it is marked
//! anyway, because the *allocator* is what marks. What it costs is atomic
//! reference counting throughout a program that uses `core/tasks`, which is the
//! price of threads rather than a price this shape adds. **Narrowing it is now
//! possible and has not been done**: G5's `Helper::Walk { op: Op::Copy }` is
//! the deep type-directed walk a per-value mark needs, and spending it that way
//! is an optimisation over an answer that is already correct rather than a fix
//! for one that is wrong.
//!
//! Two properties of the count survive the fork, and both were the reason the
//! bit is in `cap` rather than in the count itself (see
//! `layout::CAP_SHARED_FLAG`'s doc):
//!
//!  * **`IMMORTAL` saturation.** The atomic arms add and subtract a *delta* of
//!    `0` for an `IMMORTAL` block and `1` otherwise, which is the branchless
//!    `select` of the unshared arm written as an `atomicrmw` operand. A plain
//!    `fetch_add(1)` would wrap `u64::MAX` to zero and free every literal.
//!  * **The `rc == 1` uniqueness test.** Still unforked, and since G3 it has a
//!    second half: `buri_rt_unique_cap` answers `None` for a **marked** block,
//!    whatever its count. G2's argument for the bare count — *a thread holding
//!    no reference cannot make a second one* — has a premise the run baton was
//!    keeping true, that the caller holds the reference it is testing, and a
//!    borrowed parameter does not. Two threads reading `1` off one borrowed
//!    list would each take the licence. Failing the test on the mark is the
//!    over-set direction again: it costs a copy, and it is why the elision
//!    this pass plans stays sound with the baton gone. A list append
//!    claims a marked block with a compare-and-swap instead
//!    (`buri_rt_claim_unique`, #222), so only one of those threads wins.
//!
//! Two things, in order of how much they matter:
//!
//!  * **Inference.** Each parameter is `own` or `borrow`. A borrowed parameter
//!    needs no `incref` at the call and no `decref` at the end of the callee.
//!  * **Elision.** A count that goes up and back down within one basic block,
//!    with nothing between that can observe it, is removed entirely.
//!
//! **Native branch only** (`middle::native`): JavaScript is garbage collected
//! and has no use for any of it.
//!
//! # Where the operations go, and why this pass does not emit them
//!
//! `incref` and `decref` are **IR instructions**, not tree nodes:
//! [`ir::Inst::IncRef`] and [`ir::Inst::DecRef`] are in `middle::ir`'s
//! instruction set, marked as placed from this pass's plan, and both backends
//! open-code them. The layer-A tree has nowhere to put one — there is no
//! statement form for "run this for effect on a value that has already been
//! computed" that is not also a value — so materialising them here would mean
//! inventing a second representation of something the IR already spells.
//!
//! But the *analysis* has to happen on the tree. Ownership is a fixpoint over
//! the call graph, and the call graph is exact only in layer A
//! (`monomorphize.rs`, no dynamic dispatch); last use is a property of
//! evaluation order, which the tree states and the CFG has already flattened.
//!
//! So this pass computes and returns a [`Plan`], and `middle::lower` places
//! the instructions from it. That is the contract, in full:
//!
//! * **[`Plan::funcs`] is indexed by `FuncIdx`**, one [`FuncPlan`] per entry in
//!   `Program::funcs`.
//! * **[`FuncPlan::facts`] fills [`ir::Facts`]** — the ownership column, the
//!   purity fixpoint and `can_abort` — which `lower` copies onto
//!   `ir::Func` rather than recomputing. `Facts` documents these as
//!   conservative out of `lower` alone; this pass is what makes them exact.
//! * **[`FuncPlan::sites`] is keyed by [`NodeId`]**, and a `NodeId` is *the
//!   index of an expression in `typed::walk`'s pre-order over the function
//!   body*, counting from zero at the body itself. [`preorder`] is that
//!   numbering, exported so that `lower` numbers nodes with this module's
//!   function rather than with a second copy of the rule.
//! * A [`Site`] says: at node `n`, [`Position::Before`] (before the node's own
//!   code), [`Position::After`] (after the node's value exists) or
//!   [`Position::Escape`] (on the early return a `?` leaves the function by,
//!   where the node's value never exists at all) or [`Position::Rejected`]
//!   (on the path a false guard sends to the next arm), apply
//!   [`RcOp`] to the SSA value currently holding [`Site::local`]. Sites at one
//!   `(node, position)` fire **in list order**, which matters where an arm
//!   entry increfs three bindings and then decrefs the value they came out of.
//! * `DecRef`'s `drop` field — the per-type drop glue — is `lower`'s to fill
//!   from [`super::layout`], because the glue is generated per *layout* and
//!   this pass has no layout table (`middle::native` is handed a `Program` and
//!   no `Tables`). [`FuncPlan::sites`] names the local, and the local's type is
//!   `Func::locals[l].ty`, which is all `Layouts::of` needs.
//!
//! ## The one place this and `lower` have to agree
//!
//! `lower`'s header says "`middle::rc` inserts them over the CFG, where the
//! basic blocks it needs exist". The pipeline says otherwise and the pipeline
//! is right: `middle::native` calls `rc::analyze` on the *tree*, before a
//! CFG exists, and it does so because ownership is a whole-program fixpoint
//! over the call graph and `lower` runs one function at a time. So the split
//! is: the analysis here, the
//! placement in `lower`, and this plan is the interface between them.
//!
//! What `lower` has to add is small and mechanical, because it is already
//! holding both halves as it goes: it numbers the nodes it lowers with
//! [`preorder`] and, at each one, emits [`ir::Inst::IncRef`] or
//! [`ir::Inst::DecRef`] for the sites at that node — [`Target::Local`] resolved
//! through the environment it already keeps, [`Target::Node`] being the value
//! it has just produced. Nothing else in the CFG changes, and no dataflow is
//! recomputed there.
//!
//! # What is proved and what is assumed
//!
//! **Landed.** Own/borrow inference; purity and `can_abort`; the
//! insertion plan — incref on a duplicating or capturing use, decref at last
//! use, a drop at the entry of a branch that does not use a live value, a drop
//! at function entry for an owned parameter nothing reads. A functional update
//! whose base dies in it takes the base's own count, and moves out of it a
//! replaced field read once ([`FuncPlan::moved`]), so a push through the field
//! finds the list unique (`Scan::update_dying`). A function that only hands
//! back part of a borrowed argument **lends** its answer: it returns it
//! uncounted, and each caller reads the result as a projection of that
//! argument (`infer_lent`).
//!
//! **No cell reuse.** A struct, a tuple, an enum and a closure record are
//! register or stack values in both backends (`stencil/emit.rs`'s `MakeStruct`
//! writes into the frame), so a match that rebuilds a dying value has no cell
//! to write into. What allocates is a `Str`'s bytes and a `[T]`'s elements, and
//! both grow in place where each operation lives: `cli/runtime/list.rs`'s
//! `append_dest` for `push` and `concat`, and each backend's open-coded
//! `str.concat`. `cli/tests/native/ownership.rs` counts the blocks a rebuilt
//! value takes.
//!
//! **Assumed, and written down because it is a contract with the runtime.**
//! A runtime intrinsic **borrows** its arguments and returns a fresh count;
//! a call through a function *value* **owns** its arguments, because a code
//! pointer cannot carry a per-callee convention. Both are the conventions the
//! runtime already follows, and a runtime function that wanted a count would be
//! the thing that changed.
//!
//! The second of those is about a call's **arguments** and never about the
//! closure it is made *through*. [`ir::Inst::CallIndirect`] loads `code`,
//! passes `env` and returns; what frees an environment is the closure value's
//! own drop, so a call **borrows** its callee. `child_modes` said otherwise and
//! `collect_consuming` said this, and while the two disagreed every closure a
//! program called leaked its environment —
//! `tests::a_called_closure_is_not_consumed_by_the_call`.
//!
//! # Loops, which is where the counts are easiest to get wrong
//!
//! `middle::tail_calls` runs before this pass, so a tail-recursive function is
//! an [`ExprKind::Loop`] of [`ExprKind::Continue`]s by the time it arrives, and
//! a loop body is where a missing drop costs a block *per iteration* rather
//! than once. Four rules, and they are what the loop tests assert:
//!
//! * **A `Loop`'s entries are branches.** One per member of the merged
//!   tail-recursive group, entered from outside, so they are balanced against
//!   each other exactly as a `match`'s arms are.
//! * **A `Continue` carries its arguments into the next iteration's
//!   parameters**, so they are consuming uses at the parameters' own ownership
//!   — the loop's variables *are* the function's parameters, which is what
//!   makes `Continue(acc, xs)` with `xs` unchanged cost nothing at all.
//! * **A jump does not fall through.** The arguments are scanned against an
//!   *empty* liveness, which is what makes a value built in this iteration and
//!   not passed on a last use, and therefore a drop before the back edge.
//! * **A pre-jump drop is keyed on the last argument's `After`**, not on the
//!   `Continue`'s: `lower::continue_` sets the jump as the block's terminator
//!   and starts a fresh unreachable block, so anything placed after the node
//!   would be emitted into a block nothing reaches. A jump with no arguments
//!   has nothing to read and uses its own `Before`. Where every branch of an
//!   enclosing `if` or `match` jumps, the drops that would have gone after it
//!   go before each of those jumps instead — and a `match`'s scrutinee cannot
//!   be dropped at an arm's *entry*, because a payload binding points into it.
//!
//! The invariant that makes one traversal enough: the counts at a back edge
//! are the counts at the loop header. `tests::a_loop_drops_what_it_does_not_
//! carry_before_the_back_edge` checks it by replay, and the native suites
//! re-check it as `buri_rt_live_blocks` holding steady per iteration, which is
//! the same statement about the running program.
//!
//! **Not scanned: a `Lambda`'s body.** `middle::closures` runs immediately
//! before this pass and lifts every lambda to a top-level function with a plan
//! of its own, and `lower` aborts on one that survives. So a `Lambda` here is
//! treated as what it will become — a construction over its captures — and its
//! body carries no operations. While `closures` is a stub, that is a leak
//! inside a lambda and nothing worse; it goes away when the stub does.
//!
//! **Which types carry a count, and where the answer comes from.** Whether a
//! type is reference counted is a question about its *fields*, and the fields
//! of a nominal or context type are a `Tables` question that this pass cannot
//! ask — `middle::native` is handed a `Program`. So `monomorphize` records
//! them: [`monomorphize::Shapes`] is every declared type's field list, taken
//! by the pass that still had a `Tables`, and [`Syntactic`] substitutes into
//! it. [`Counted`] is the classifier interface, and a type it cannot classify is
//! listed in [`FuncPlan::unclassified`] and gets **no reference operations at
//! all** — that direction is a leak, and the other direction is an increment
//! applied to an integer, which is a miscompile.
//!
//! Before the shapes, the answer came from the program's descriptors and its
//! literals alone, which left two holes: a `Ty::Ctx` is written down nowhere,
//! so no literal ever names one, and an `Option<T>` that only ever arrives
//! *from* `list.get` or `list.find` is constructed by no `.Some(..)` either.
//! Both were `Unknown`, so the payload `list.get` retained was released by
//! nothing. `tests::a_context_and_an_option_no_literal_builds_are_both_counted`
//! is that pair, and it also asserts the whole list is empty.
//!
//! **Both native backends build a [`Syntactic`] from the same `Program`** and
//! ask it rather than their own layout table wherever they emit one half of a
//! pair this pass completes (`stencil::emit`'s `rc_counted`). A classifier
//! that answered differently there would be a retain with no release or a
//! release with no retain, so the answer travelling *with* the program is what
//! keeps the two halves from disagreeing.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "every counter here indexes a tree already in memory: a pre-order \
              node number bounded by the node count, a subtree size that is a \
              sum of subtree sizes, and a parameter index bounded by a \
              signature. The one subtraction is a `saturating_sub`."
)]

use crate::compiler::middle::ir;
use crate::compiler::middle::monomorphize::{self, Func, FuncKind, Program};
use crate::compiler::semantics::layered::{Dense, DenseId, Mint};
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    self, Expr, ExprKind, OptionOrResult, PatKind, Pattern, Stmt,
};
use crate::compiler::semantics::types::{self, FieldId, FuncIdx, LocalId, Prim, Ty, TyKind};
use crate::diagnostics::Invariant as _;
use crate::hash::{Map as HashMap, Set as HashSet};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// The plan
// ---------------------------------------------------------------------------

/// An expression's index in `typed::walk`'s pre-order over one function body.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(pub u32);

/// A node's place in a pre-order walk while the walk numbers it. Only the
/// walk's own table mints one, so writing a subtree's size back on the way out
/// is a lookup that can't miss.
#[derive(Clone, Copy)]
struct Pre(usize);

impl DenseId for Pre {
    fn from_index(i: usize, _: Mint) -> Self {
        Pre(i)
    }

    fn to_index(self) -> usize {
        self.0
    }
}

impl Pre {
    fn id(self) -> u32 {
        u32::try_from(self.0).unwrap_or(u32::MAX)
    }
}

impl NodeId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Where a reference operation goes relative to the node it is keyed on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Position {
    /// Before the node's own code runs. Used for a drop at the entry of a
    /// branch, and for a drop of a parameter nothing reads.
    Before,
    /// After the node's value exists. Used for the increment a duplicating use
    /// needs.
    After,
    /// On the path that **leaves the function** from this node without
    /// producing its value: a `?` whose operand was `.None` or `.Err(e)`.
    ///
    /// Only [`ExprKind::Try`] has one, and it is a position rather than a node
    /// because the early return has no node of its own — `lower::try_` invents
    /// the block it lives in. `Before` runs on both paths and `After` runs only
    /// on the one that continues, so neither can carry a drop that belongs to
    /// the escape alone: the drops a `?` needs are exactly [`Scan::balance`]'s
    /// — everything this function still owns that the abandoned continuation
    /// would have released.
    Escape,
    /// On the path a match arm's **guard** takes when it is false, to the next
    /// arm. Only a guard node has one. A `..rest` binding is allocated before
    /// the guard runs, and the arm it belongs to is the only one that knows
    /// about it, so where the guard fails is where it has to be released.
    Rejected,
}

impl Position {
    /// The order the positions are emitted in at one node, for [`order_sites`].
    pub fn ordinal(self) -> u8 {
        match self {
            Position::Before => 0,
            Position::After => 1,
            Position::Escape => 2,
            Position::Rejected => 3,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RcOp {
    IncRef,
    DecRef,
}

/// What a reference operation applies to.
///
/// Both cases are things `lower` is holding when it reaches the node: a local
/// is in its environment, and a node's value is what it just emitted. A
/// temporary has no name, which is why it is named by the node that produced
/// it — `f(g(x))` where `f` borrows has to drop what `g` returned, and there is
/// no binding to hang that on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Target {
    Local(LocalId),
    Node(NodeId),
    /// A struct local released **field by field, except the fields the mask
    /// names**: a dying update's base on the path a `?` leaves by, after the
    /// update moved those fields out of it ([`moved_fields`]), or a struct
    /// whose last use took a field out of it ([`Scan::moved_from_dying`]).
    /// Only ever a [`RcOp::DecRef`].
    LocalExcept(LocalId, u64),
}

/// One reference operation, and where it goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Site {
    pub node: NodeId,
    pub at: Position,
    pub op: RcOp,
    pub target: Target,
}

impl Site {
    /// The local this operates on, where it operates on one.
    pub fn local(&self) -> Option<LocalId> {
        match self.target {
            Target::Local(l) | Target::LocalExcept(l, _) => Some(l),
            Target::Node(_) => None,
        }
    }
}

/// Everything this pass learned about one function.
#[derive(Clone, Debug)]
pub struct FuncPlan {
    /// One per parameter, in declaration order.
    pub params: Vec<ir::Ownership>,
    pub purity: ir::Purity,
    pub can_abort: bool,
    /// [`Answers::lent`].
    pub lent: Option<usize>,
    /// Sorted by `(node, position)`, and stable within one key.
    pub sites: Vec<Site>,
    /// Types [`Counted`] could not answer for, which is why they carry no
    /// reference operations.
    pub unclassified: Vec<Ty>,
    /// Projections whose duplicating use may be answered by asking the parent
    /// rather than unconditionally: the node is a field or element read, and
    /// `Some(local)` is a dying local root while `None` inherits from the
    /// immediate temporary base expression (`$pieceOf`). Empty unless
    /// [`Options::sharing`] is on.
    pub inherits: Vec<(NodeId, Option<LocalId>)>,
    /// The fields a native functional update **moves** out of its dying base:
    /// the update's node, and the index of a field it replaces whose one read
    /// took the base's count rather than a new one. `lower` releases the old
    /// value of every replaced field after the struct is built, except these,
    /// which whoever read them now releases. Sorted. Empty under
    /// [`Options::sharing`]. See [`Scan::update_dying`].
    pub moved: Vec<(NodeId, FieldId)>,
    /// The `match` arms, by their bodies' nodes, that take apart a scrutinee
    /// the function is done with: each name the arm binds out of it holds the
    /// count the scrutinee held for that value, and the scrutinee itself is
    /// released by nobody. Nothing is placed for it, so this is what tells a
    /// reader of the plan where those counts went. Sorted. See [`Scan::arm`].
    pub taken_apart: Vec<NodeId>,
    /// Those of [`FuncPlan::taken_apart`] whose pattern binds a boxed field:
    /// the name takes the box's count for the value inside it, which `lower`
    /// moves out with `ir::Inst::Unbox` once the arm's tests have passed, so
    /// a box nothing else holds is freed without touching what it held.
    /// Sorted. Native only.
    pub unboxes: Vec<NodeId>,
    /// The `match`es, by their nodes, on a tuple whose every counted element
    /// is a local the function is done with: each element is a scrutinee of
    /// its own, which each arm takes apart, hands on or releases. The tuple
    /// itself holds no count. Sorted. Native only. See [`Scan::split`].
    pub split: Vec<NodeId>,
    /// The tuple positions of a [`FuncPlan::split`] match that an arm takes
    /// apart, by the arm body's node, and whether the position moves a boxed
    /// field out, as [`FuncPlan::unboxes`] does a whole pattern's. Sorted.
    pub parts_apart: Vec<(NodeId, u32, bool)>,
    /// Under [`Options::sharing`], the names those arms bind that can reach a
    /// list. Each takes the scrutinee's mark rather than one of its own, as a
    /// `let`'s names do. Sorted.
    pub inherited: Vec<LocalId>,
    /// Where in memory each node the rest of the plan names is.
    pub addresses: Addresses,
}

/// The address of every node a [`FuncPlan`] names, so that `lower`, which
/// asks the node it is holding what its pre-order id is, need not walk the
/// body again to find out. `body` is the address of the body the plan was
/// made from.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Addresses {
    pub body: usize,
    /// By address.
    pub named: Vec<(usize, NodeId)>,
}

impl Addresses {
    /// The addresses of the nodes `named`, sorted pre-order ids, by a walk of
    /// `body`: what the scan records without one.
    pub fn of(body: &Expr, named: &[u32]) -> Addresses {
        let mut found = Vec::with_capacity(named.len());
        let mut next = named.iter().peekable();
        preorder(body, &mut |id, e| {
            if next.next_if_eq(&&id.0).is_some() {
                found.push((std::ptr::from_ref(e).addr(), id));
            }
        });
        found.sort_unstable();
        Addresses {
            body: std::ptr::from_ref(body).addr(),
            named: found,
        }
    }
}

impl std::fmt::Debug for Addresses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} addresses", self.named.len())
    }
}

impl Default for FuncPlan {
    /// What a function nothing is known about gets: every parameter owned,
    /// effectful and abort-capable — the conservative row
    /// `ir::Facts` describes.
    fn default() -> FuncPlan {
        FuncPlan {
            params: Vec::new(),
            purity: ir::Purity::Effectful,
            can_abort: true,
            lent: None,
            sites: Vec::new(),
            unclassified: Vec::new(),
            inherits: Vec::new(),
            moved: Vec::new(),
            taken_apart: Vec::new(),
            unboxes: Vec::new(),
            split: Vec::new(),
            parts_apart: Vec::new(),
            inherited: Vec::new(),
            addresses: Addresses::default(),
        }
    }
}

impl FuncPlan {
    /// The operations at one node, in the order they must be emitted.
    pub fn at(&self, node: NodeId, at: Position) -> impl Iterator<Item = &Site> {
        self.sites
            .iter()
            .filter(move |s| s.node == node && s.at == at)
    }

    /// Every node the plan names, sorted: each site's node and target node,
    /// each update that moved a field and each arm that unboxes, whole or
    /// by tuple position.
    pub fn named(&self) -> Vec<u32> {
        let mut wanted: Vec<u32> = Vec::with_capacity(self.sites.len().saturating_mul(2));
        for site in &self.sites {
            wanted.push(site.node.0);
            if let Target::Node(n) = site.target {
                wanted.push(n.0);
            }
        }
        wanted.extend(self.moved.iter().map(|(n, _)| n.0));
        wanted.extend(self.unboxes.iter().map(|n| n.0));
        wanted.extend(
            self.parts_apart
                .iter()
                .filter(|(_, _, boxed)| *boxed)
                .map(|(n, _, _)| n.0),
        );
        wanted.sort_unstable();
        wanted.dedup();
        wanted
    }
}

/// What `lower` reads.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// One per `Program::funcs` entry, under the same id.
    pub funcs: Dense<FuncIdx, FuncPlan>,
    /// Whether any value of this program can come to be reachable from a
    /// second thread — see [`crosses_tasks`].
    ///
    /// A **whole-program** answer, not a per-function or per-value one, and
    /// [`crosses_tasks`]'s doc is the argument for that. It reaches
    /// `ir::Program::crosses_tasks`, and from there both native backends,
    /// which emit `buri_rt_values_may_cross_tasks()` into `main` when it is
    /// true. Every block the program allocates is then counted atomically and
    /// no block of any other program is.
    pub crosses_tasks: bool,
}

impl Plan {
    pub fn func(&self, f: FuncIdx) -> &FuncPlan {
        self.funcs.get(f)
    }
}

/// What the pass is allowed to do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Whether to answer JavaScript's question instead of the native one:
    /// *where does a second reference to a value come into existence*, with no
    /// releases anywhere. Off by default, and [`sharing`] is the only caller
    /// that turns it on.
    ///
    /// Three things change under it, and each is a place where the native
    /// convention says something a garbage collector makes false:
    ///
    ///  * The list operations that grow a list **consume** their receiver, so
    ///    a caller that goes on using one duplicates it. Native does not need
    ///    this — `append_dest` tests the count at run time — and JavaScript
    ///    has no count to test.
    ///  * A **lambda's body is scanned**, because `middle::closures` does not
    ///    run on this branch and there is no lifted function to carry a plan
    ///    of its own. Its parameters are owned: every runtime function that
    ///    calls one hands it values it has already marked.
    ///  * A projection out of a **dying** parent records [`FuncPlan::inherits`]
    ///    rather than only a duplicating use, which is Perceus's drop
    ///    specialisation with the answer deferred to run time.
    pub sharing: bool,
}

// ---------------------------------------------------------------------------
// Which types carry a count
// ---------------------------------------------------------------------------

/// Whether a value of a type holds a reference to a counted allocation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Yes,
    No,
    /// Not answerable from anything the program carries. Treated as `No` —
    /// which is a leak — and recorded in [`FuncPlan::unclassified`] so that it
    /// is a list somebody can assert is empty rather than a silent one.
    Unknown,
}

/// The classifier.
pub trait Counted {
    fn counted(&mut self, ty: &Ty) -> Answer;

    /// Whether `middle::layout` puts a field of this type behind a box in this
    /// owner (`Layouts::boxes`). A boxed field is a load through a block of
    /// its own, so reading one is not a word of the owner's value. A
    /// classifier with no shapes to ask answers that nothing is.
    fn boxes(&mut self, owner: &Ty, field: &Ty) -> bool {
        let _ = (owner, field);
        false
    }

    /// Whether `ty` is an `EnumRepr::PointerNiche` enum (2-variant recursive
    /// enum represented as a nullable heap block pointer).
    fn is_pointer_niche(&mut self, ty: &Ty) -> bool {
        let _ = ty;
        false
    }

    /// How many fields a record or tuple of this type has, and `None` for
    /// any other type.
    fn width(&mut self, ty: &Ty) -> Option<usize>;
}

/// The answer from what a program carries about its own types.
///
/// A `Str` and a `[T]` are counted by construction; a function value carries a
/// closure environment; a numeric or boolean primitive is not counted at all.
/// Everything else is decided by its fields, and [`monomorphize::Shapes`] is
/// where the fields come from — the declared ones, recorded by the pass that
/// still had a `Tables`, so a nominal or context type is answered whether or
/// not any body in this program happens to construct one.
///
/// **Both native backends build one of these from the same `Program`** and ask
/// it rather than their own layout table wherever they emit one half of a pair
/// this pass completes (`stencil::emit`'s `rc_counted`). So the shapes are
/// the single source of the answer, and the two halves cannot disagree.
///
/// The name is now narrower than the type: this is no longer only what syntax
/// can say. It stays because `stencil/mod.rs` and `llvm/emit.rs` name it, and
/// a rename would be an edit to two files for a word.
#[derive(Clone)]
pub struct Syntactic {
    shapes: std::sync::Arc<monomorphize::Shapes>,
    /// Each answer the depth bound didn't cut short, with the depth its walk
    /// needed. See [`Syntactic::answer`].
    memo: HashMap<Ty, (Answer, usize)>,
    /// Each answer [`Counted::counted`] gave. A question from outside always
    /// starts at the same depth with nothing being visited, so its answer is
    /// the same whenever it is asked, even one the depth bound cut short,
    /// which [`Syntactic::memo`] can't keep.
    asked: HashMap<Ty, Answer>,
    /// Which leaves answer `Yes`. See [`Leaves`].
    leaves: Leaves,
    /// The types the walk is inside.
    visiting: HashSet<Ty>,
    /// Whether the current walk reached the depth bound, and the depth it
    /// needed so far.
    cut: bool,
    need: usize,
    /// `middle::layout`'s recursion analysis over [`Syntactic::shapes`], for
    /// [`Counted::boxes`]. Built on the first question.
    cycles: Option<std::sync::Arc<crate::compiler::middle::layout::Cycles>>,
}

/// What a walk of a type is looking for.
///
/// The walk is the same either way — a nominal type is its fields, a tuple is
/// its components — and only the leaves differ. Two questions share it because
/// getting the *walk* right is the whole difficulty: the shapes, the
/// substitution and the recursion bound are what took the work, and a second
/// copy of them is a second chance to answer a recursive type wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Leaves {
    /// Anything that holds a reference-counted allocation: a `Str`, a `[T]`, a
    /// function value's environment. What the native branch asks.
    Counted,
    /// A `[T]` and nothing else — the only thing an in-place operation ever
    /// writes to, so the only thing a sharing mark is about. A `Str` is an
    /// immutable JavaScript string and a function value is a closure, and
    /// neither can be written through.
    Lists,
}

impl Syntactic {
    pub fn new(program: &Program) -> Syntactic {
        Syntactic {
            shapes: program.shapes.clone(),
            memo: HashMap::default(),
            asked: HashMap::default(),
            leaves: Leaves::Counted,
            visiting: HashSet::default(),
            cut: false,
            need: 0,
            cycles: None,
        }
    }

    /// The same table, asked whether a value can reach a **list**.
    pub fn for_lists(program: &Program) -> Syntactic {
        Syntactic {
            leaves: Leaves::Lists,
            ..Syntactic::new(program)
        }
    }

    /// Whether a leaf that carries a count but is never written through
    /// answers yes.
    fn opaque_leaf(&self) -> Answer {
        match self.leaves {
            Leaves::Counted => Answer::Yes,
            Leaves::Lists => Answer::No,
        }
    }

    /// The answer for one type, with the recursion handled the way each
    /// question needs it.
    ///
    /// **Counted** says `Yes` for a type that reaches itself: it is behind a
    /// pointer, so it carries a count whatever else it holds. A depth bound
    /// also says `Yes`, for type arguments that grow without repeating.
    ///
    /// **Lists** cannot borrow that shortcut. "Reaches a list" is a least
    /// fixed point, and an expression tree that reaches only itself and an
    /// `Int` reaches no list at all — answering `Yes` there marks every node
    /// of every interpreter in the language for nothing. So the cycle is cut
    /// with a visited set and contributes nothing, which is the fixed point;
    /// an answer computed inside one is not memoised, because it is only true
    /// under the assumption the outer walk is still testing. The bound says
    /// `Unknown`.
    ///
    /// Either way, an answer is the one a walk with an empty memo would give,
    /// whatever was asked before. So the memo keeps no answer the bound cut
    /// short, and each kept answer records the depth its walk needed. Asked
    /// with less, a counted `No` is `Yes`, as the bound would make it, and a
    /// lists answer is walked again.
    fn answer(&mut self, ty: &Ty, depth: usize) -> Answer {
        let counted = self.leaves == Leaves::Counted;
        if let Some(&(a, need)) = self.memo.get(ty) {
            if depth >= need || (counted && a == Answer::Yes) {
                self.need = self.need.max(need);
                return a;
            }
            if counted {
                self.cut = true;
                return Answer::Yes;
            }
        }
        if !self.visiting.insert(*ty) {
            return if counted { Answer::Yes } else { Answer::No };
        }
        let cut = std::mem::replace(&mut self.cut, depth == 0);
        let need = std::mem::replace(&mut self.need, 0);
        let a = self.walk(ty, depth);
        self.visiting.remove(ty);
        let mine = self.need + 1;
        if !self.cut && (counted || self.visiting.is_empty()) {
            self.memo.insert(*ty, (a, mine));
        }
        self.cut |= cut;
        self.need = need.max(mine);
        a
    }

    /// One level of the type, with the components asked through
    /// [`Syntactic::answer`].
    fn walk(&mut self, ty: &Ty, depth: usize) -> Answer {
        crate::profile::work(crate::profile::Work::TypesWalkedForCounts, 1);
        if depth == 0 {
            return match self.leaves {
                Leaves::Counted => Answer::Yes,
                Leaves::Lists => Answer::Unknown,
            };
        }
        match ty.kind() {
            TyKind::Array(_) => Answer::Yes,
            TyKind::Fn(..) => self.opaque_leaf(),
            TyKind::Unit => Answer::No,
            TyKind::Tuple(ts) => self.join_of(ts, depth),
            // A context value is a record of the values bound to its effects
            // (SPEC 11.3), and one of those is as often a closure as it is a
            // zero-sized marker. Nothing writes a `Ty::Ctx` down, so no
            // literal in any body names one and the scans below never see it:
            // without the shapes every context in the program was `Unknown`.
            TyKind::Ctx(id, args) => match self.shapes.ctxs.get(id.index()) {
                Some(bindings) => {
                    let bindings: Vec<Ty> = bindings
                        .iter()
                        .map(|b| types::substitute(b, args, None))
                        .collect();
                    self.join_of(&bindings, depth)
                }
                None => Answer::Unknown,
            },
            TyKind::Con(con, args) => match self
                .shapes
                .cons
                .get(con.index())
                .or_ice("`monomorphize::shapes_of` records every constructor")
            {
                monomorphize::ConShape::Prim(p) => {
                    if matches!(p, Prim::Str | Prim::Template) {
                        self.opaque_leaf()
                    } else {
                        Answer::No
                    }
                }
                monomorphize::ConShape::Struct(declared)
                | monomorphize::ConShape::Enum(declared) => {
                    // The declared fields still carry the type's own
                    // `Ty::Param`s, so this instantiation's arguments are what
                    // turn `Option<T>`'s payload into the `Str` it is here.
                    let fields: Vec<Ty> = declared
                        .clone()
                        .iter()
                        .map(|f| types::substitute(f, args, None))
                        .collect();
                    self.join_of(&fields, depth)
                }
            },
            _ => Answer::Unknown,
        }
    }

    /// The components' [`join`], asked in order.
    ///
    /// **A `Yes` the bound didn't cut short settles it**, so the rest go
    /// unasked and the answer isn't cut short either. Neither question's
    /// bound answers `Yes` for nothing: a cut-short part only ever adds a
    /// `Yes` or an `Unknown`, which a settled `Yes` already outranks. So the
    /// answer is kept, and a chain of types each holding a list beside a
    /// type nested past the bound is walked once rather than at every
    /// question that reaches it.
    fn join_of(&mut self, fields: &[Ty], depth: usize) -> Answer {
        let entry = self.cut;
        let mut cut = entry;
        let mut parts: Vec<Answer> = Vec::with_capacity(fields.len());
        for t in fields {
            self.cut = false;
            let a = self.answer(t, depth - 1);
            if a == Answer::Yes && !self.cut {
                self.cut = entry;
                return a;
            }
            cut |= self.cut;
            parts.push(a);
        }
        self.cut = cut;
        join(&parts)
    }
}

/// A value is counted when any component is, unknown when a component is
/// unknown and none is counted, and uncounted only when every component is.
fn join(parts: &[Answer]) -> Answer {
    use buri_kernel::inline::{join_counted, CountedAnswer};
    let mapped: Vec<CountedAnswer> = parts
        .iter()
        .map(|part| match part {
            Answer::No => CountedAnswer::No,
            Answer::Unknown => CountedAnswer::Unknown,
            Answer::Yes => CountedAnswer::Yes,
        })
        .collect();
    match join_counted(&mapped) {
        CountedAnswer::No => Answer::No,
        CountedAnswer::Unknown => Answer::Unknown,
        CountedAnswer::Yes => Answer::Yes,
    }
}

impl Counted for Syntactic {
    fn width(&mut self, ty: &Ty) -> Option<usize> {
        match ty.kind() {
            TyKind::Tuple(ts) => Some(ts.len()),
            TyKind::Con(con, _) => match self.shapes.cons.get(con.index()) {
                Some(monomorphize::ConShape::Struct(declared)) => Some(declared.len()),
                _ => None,
            },
            _ => None,
        }
    }

    fn boxes(&mut self, owner: &Ty, field: &Ty) -> bool {
        let shapes = &self.shapes;
        self.cycles
            .get_or_insert_with(|| {
                std::sync::Arc::new(crate::compiler::middle::layout::Cycles::from_shapes(shapes))
            })
            .boxes(owner, field)
    }

    fn is_pointer_niche(&mut self, ty: &Ty) -> bool {
        match ty.head() {
            Some(con)
                if self
                    .shapes
                    .pointer_niche_candidates
                    .get(con.index())
                    .copied()
                    .unwrap_or(false) =>
            {
                crate::compiler::middle::layout::Cycles::reaches_itself(&self.shapes, con)
            }
            _ => false,
        }
    }

    fn counted(&mut self, ty: &Ty) -> Answer {
        if let Some(&a) = self.asked.get(ty) {
            return a;
        }
        // Eight is past the nesting any concrete type in the standard library
        // has, and a type deeper than that is one behind a pointer anyway.
        let a = self.answer(ty, 8);
        // The two questions have opposite safe directions. A release the
        // native branch is unsure about is a leak; a mark this branch is
        // unsure about is an aliased list nobody copied, so an unanswerable
        // type is marked rather than skipped.
        let a = match (self.leaves, a) {
            (Leaves::Lists, Answer::Unknown) => Answer::Yes,
            _ => a,
        };
        self.asked.insert(*ty, a);
        a
    }
}

// ---------------------------------------------------------------------------
// Naming what a `let` throws away
// ---------------------------------------------------------------------------

/// Gives every counted value a `let` pattern does **not** bind a name, so that
/// the plan below has something to release it by.
///
/// **A destructuring `let` distributes what it was handed and does not
/// dispose of the rest.** [`Target`] names a local or a node, and the
/// positions a pattern skips are neither: `let (q, _) = nextToken(ctx, p)`
/// takes the pair the call answered, hands element 0 to `q` — which the scan
/// drops at the end of the scope, balancing the one count the call gave — and
/// leaves element 1 with no name at all. Nothing released it. `match` needs
/// none of this, which is why the defect was only ever here: an arm's unbound
/// payload goes with the scrutinee, and [`Scan::match_`] releases the
/// scrutinee whole.
///
/// The fix is to stop throwing the value away. A skipped position inside a
/// pattern that binds *something* becomes a binding of its own, on a local
/// nobody reads — which is a shape the scan already handles exactly right:
/// [`Scan::expr`]'s `Stmt::Let` arm drops a binding nothing reads where it is
/// bound. A pattern that binds *nothing at all* is left alone, because
/// `let _ = f(ctx);` is already scanned as the statement it is — the value
/// borrowed, the temporary dropped after it — and that is the better plan of
/// the two.
///
/// Only tuple, struct and variant positions are walked, because those are the
/// patterns a `let` can hold: an array pattern tests a length and a literal
/// tests a value, so neither is irrefutable and the front end refuses both
/// here. A binding that carries a sub-pattern is not walked either — the outer
/// name already covers everything under it, and a second name for one value is
/// a second release.
///
/// A `match` arm is named the same way, for the moves [`name_in`] describes;
/// a literal it skips over keeps its test, under the name.
///
/// `counted` is the classifier the analysis will run with, built over this
/// program by the caller.
pub fn name_discards(program: &mut Program, counted: &mut dyn Counted) {
    for f in &mut program.funcs {
        let Func { locals, kind, .. } = f;
        let FuncKind::Body(body) = kind else { continue };
        name_in(locals, body, counted);
    }
}

/// Every `let` in `e` and everything under it, and every unguarded arm of a
/// `match`.
///
/// An arm is named for [`Scan::arm`]'s moves: a scrutinee the function is done
/// with is taken apart there, each name the arm reads keeping its count and
/// each it doesn't released, so a position with no name would be released by
/// nobody. A guarded arm may not be the one that runs, so it never moves and
/// isn't named.
fn name_in(locals: &mut typed::Locals, e: &mut Expr, counted: &mut dyn Counted) {
    match &mut e.kind {
        ExprKind::Block { stmts, .. } => {
            for s in stmts.iter_mut() {
                let Stmt::Let { pattern, .. } = s else {
                    continue;
                };
                if binds_something(pattern) {
                    name_skipped(locals, pattern, counted);
                }
            }
        }
        ExprKind::Match { arms, .. } => {
            for a in arms.iter_mut().filter(|a| a.guard.is_none()) {
                if binds_something(&a.pattern) {
                    name_skipped(locals, &mut a.pattern, counted);
                }
            }
        }
        _ => {}
    }
    typed::children_mut(e, &mut |c| name_in(locals, c, counted));
}

fn binds_something(p: &typed::Pattern) -> bool {
    let mut any = false;
    p.each_bind(&mut |_| any = true);
    any
}

/// Names every position under `p` that binds nothing and carries a count.
///
/// A position that binds nothing and is *not* counted holds nothing counted
/// either — an aggregate is counted when any of its fields is — so there is
/// nothing below it to walk to.
fn name_skipped(locals: &mut typed::Locals, p: &mut Pattern, counted: &mut dyn Counted) {
    let parts: Vec<&mut Pattern> = match &mut p.kind {
        PatKind::Tuple(ps) => ps.iter_mut().collect(),
        PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
            fields.iter_mut().map(|f| &mut f.pattern).collect()
        }
        _ => Vec::new(),
    };
    for part in parts {
        if binds_something(part) {
            name_skipped(locals, part, counted);
        } else if counted.counted(&part.ty) == Answer::Yes {
            name_one(locals, part);
        }
    }
}

/// Wraps one pattern in a binding on a fresh local.
fn name_one(locals: &mut typed::Locals, p: &mut Pattern) {
    let local = locals.push(typed::Local {
        name: Name::new("discarded"),
        ty: p.ty,
        span: p.span,
    });
    // A `_` tests nothing, so the binding replaces it outright; anything else
    // still has its test to do, under the name.
    let sub = match std::mem::replace(&mut p.kind, PatKind::Wild) {
        PatKind::Wild => None,
        other => Some(Box::new(Pattern {
            kind: other,
            ty: p.ty,
            span: p.span,
        })),
    };
    p.kind = PatKind::Bind { local, sub };
}

// ---------------------------------------------------------------------------
// The pass
// ---------------------------------------------------------------------------

/// The analysis, asked JavaScript's question: where does a second
/// reference to a value come into existence?
///
/// The plan that comes back is read for its [`RcOp::IncRef`] sites and its
/// [`FuncPlan::inherits`] and for nothing else — a garbage collector has no use
/// for a release, and the JavaScript backend emits none.
pub fn sharing(program: &Program) -> Plan {
    let mut counted = Syntactic::for_lists(program);
    analyze(program, &mut counted, &Options { sharing: true })
}

/// Infers ownership, decides where every reference operation goes, and pairs
/// dying values with constructions, against a caller's own [`Counted`] and
/// options.
///
/// Returns the plan rather than changing the tree: the operations are IR
/// instructions, and `lower` places them. See the module docs for the contract.
pub fn analyze<C: Counted + Clone + Sync>(
    program: &Program,
    counted: &mut C,
    opts: &Options,
) -> Plan {
    answers(program, counted, opts, &Fixed::default(), &[], false).plan(
        program,
        counted,
        opts,
        &|_| true,
    )
}

/// What a caller of a function reads of the whole-program answers: its
/// ownership row and its effects.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Summary {
    pub params: Vec<ir::Ownership>,
    pub purity: ir::Purity,
    pub can_abort: bool,
    /// [`Answers::lent`].
    pub lent: Option<usize>,
}

/// Functions whose answers are already known, with those answers. [`answers`]
/// takes them as they are and walks none of their bodies.
pub type Fixed = crate::hash::Map<FuncIdx, Summary>;

/// The whole-program half of [`analyze`]: each function's ownership row and
/// effects, which are fixpoints over the call graph, and whether values cross
/// tasks.
///
/// A build that already has a function's code doesn't need the rest of its
/// plan, the sites, which [`Answers::plan`] scans function by function.
///
/// Each function in `fixed` answers as `fixed` says. Its body isn't walked,
/// and the rest of the program converges against its answers: a fixpoint
/// solved a part at a time, each part against the others' solutions, is the
/// fixpoint of the whole (Bekić's lemma), so the answers are the ones the
/// whole program would get as long as `fixed`'s are.
///
/// `shared` says the build shares units between programs, where a
/// function's answers must follow from its key alone, so what its callers
/// hand it ([`Handed`]) is left out.
pub fn answers(
    program: &Program,
    counted: &mut dyn Counted,
    opts: &Options,
    fixed: &Fixed,
    valued: &[FuncIdx],
    shared: bool,
) -> Answers {
    // One call graph and one callees-first order, shared by both fixpoints
    // that close over it.
    // Natively, which functions grow their receiver in place; under
    // `sharing`, nothing, which is also what turns the native rules off.
    let growers: Dense<FuncIdx, bool> = program
        .funcs
        .map(|f| matches!(&f.kind, FuncKind::Intrinsic(k) if grows(k)));
    let pieces = (!opts.sharing).then_some(&growers);
    // Natively, what callers hand each parameter, but not where the build
    // shares units: [`Handed`] says why.
    let mut handed = (pieces.is_some() && !shared).then(|| Handed::new(program));
    let (deps, effects, shapes) = call_graph(program, fixed, pieces, handed.as_mut());
    let held = handed.map(|h| h.held());
    let held = held.as_ref().map_or(&[][..], Dense::as_slice);
    let order = super::strongly_connected(&deps);
    let mut ownership = infer_ownership(
        program, counted, opts, &deps, &order, fixed, &shapes, pieces, held,
    );
    let (purity, can_abort) = infer_effects(program, &deps, &effects, &order, fixed);
    // A `Continue` into a fixed function promotes its row against the jumping
    // one's; its answers are already the whole program's, so they stand.
    for (i, s) in fixed {
        ownership.get_mut(*i).clone_from(&s.params);
    }
    // The whole-program escape answer. `program.funcs` is the
    // post-monomorphization set, so an intrinsic present in it is one the
    // program can *reach* — the same reachability `infer_effects`'s fixpoint
    // computes, asked of a set of keys rather than propagated to callers,
    // because the mark it feeds is set once for the whole artifact and there
    // is no caller to attribute it to.
    let crosses_tasks = reaches_a_crossing(program);
    let lent = infer_lent(program, counted, opts, &ownership, fixed, &shapes, valued);
    Answers {
        ownership,
        purity,
        can_abort,
        crosses_tasks,
        lent,
    }
}

/// [`answers`]'s result: what a function's plan takes from the whole program.
pub struct Answers {
    ownership: Own,
    purity: Dense<FuncIdx, ir::Purity>,
    can_abort: Dense<FuncIdx, bool>,
    /// [`Plan::crosses_tasks`].
    pub crosses_tasks: bool,
    lent: Dense<FuncIdx, Option<usize>>,
}

impl Answers {
    /// Function `f`'s ownership row, one per parameter.
    pub fn params(&self, f: FuncIdx) -> &[ir::Ownership] {
        self.ownership.get(f)
    }

    pub fn purity(&self, f: FuncIdx) -> ir::Purity {
        *self.purity.get(f)
    }

    pub fn can_abort(&self, f: FuncIdx) -> bool {
        *self.can_abort.get(f)
    }

    /// The parameter `f` lends its answer out of, if it does: the value it
    /// returns is words of that argument with no count of its own
    /// ([`infer_lent`]).
    pub fn lent(&self, f: FuncIdx) -> Option<usize> {
        *self.lent.get(f)
    }

    /// What a caller of `f` reads of these answers.
    pub fn summary(&self, f: FuncIdx) -> Summary {
        Summary {
            params: self.params(f).to_vec(),
            purity: self.purity(f),
            can_abort: self.can_abort(f),
            lent: self.lent(f),
        }
    }

    /// The plan, with the sites of every function `scan` answers true for.
    /// Every other function gets its row and effects and no sites, which is
    /// all a caller of it reads.
    pub fn plan<C: Counted + Clone + Sync>(
        &self,
        program: &Program,
        counted: &C,
        opts: &Options,
        scan: &(dyn Fn(FuncIdx) -> bool + Sync),
    ) -> Plan {
        // One `FuncPlan` per function, across the cores. Every scan is a pure
        // function of its function, the whole-program answers above, and a
        // classifier of its own — the memo is a cache, so a per-worker clone
        // gives the same answers as one shared table. `parallel::map_with`
        // returns the plans in index order, so the vector is the same as the
        // serial one.
        let entries: Vec<(FuncIdx, &Func)> = program.funcs.entries().collect();
        let lent: Dense<FuncIdx, bool> = entries
            .iter()
            .map(|(_, f)| {
                opts.sharing
                    && matches!(&f.kind, FuncKind::Intrinsic(k) if matches!(k.as_str(), "list.get" | "list.at"))
            })
            .collect();
        let funcs: Dense<FuncIdx, FuncPlan> = crate::parallel::map_items_with(
            &entries,
            || (counted.clone(), Scratch::default()),
            |(worker, scratch), _, &(i, f)| {
                let body = f.body().filter(|_| scan(i));
                scan_func(worker, scratch, self, opts, &lent, i, f, body)
            },
        )
        .into_iter()
        .collect();
        Plan {
            funcs,
            crosses_tasks: self.crosses_tasks,
        }
    }
}

/// One function's reference-counting plan: its ownership row, its effects, and
/// where every `incref`/`decref` goes. Pure in `i` — it reads the whole-program
/// answers and its own classifier, and writes nothing shared — which is what
/// lets `analyze` run it across the cores. Its sites come from `body`, which
/// is `f`'s body or nothing.
#[expect(
    clippy::too_many_arguments,
    reason = "the worker's two halves, the program's answers, and the function"
)]
fn scan_func(
    counted: &mut dyn Counted,
    scratch: &mut Scratch,
    answers: &Answers,
    opts: &Options,
    lent: &Dense<FuncIdx, bool>,
    i: FuncIdx,
    f: &Func,
    body: Option<&Expr>,
) -> FuncPlan {
    {
        let ownership = &answers.ownership;
        let params = ownership.get(i).clone();
        let mut plan = FuncPlan {
            params,
            purity: answers.purity(i),
            can_abort: answers.can_abort(i),
            lent: answers.lent(i),
            sites: Vec::new(),
            unclassified: Vec::new(),
            inherits: Vec::new(),
            moved: Vec::new(),
            taken_apart: Vec::new(),
            unboxes: Vec::new(),
            split: Vec::new(),
            parts_apart: Vec::new(),
            inherited: Vec::new(),
            addresses: Addresses::default(),
        };
        if let Some(body) = body {
            let BodyIndex {
                sizes,
                mut jumps_before,
                mentions,
                binders,
                let_bound: bound,
                addresses,
                field_reads,
            } = BodyIndex::of(body, &f.locals, scratch, opts.sharing);
            let mut child_at = std::mem::take(&mut scratch.child_at);
            let mut child_ids = std::mem::take(&mut scratch.child_ids);
            child_index(sizes.as_slice(), &mut child_at, &mut child_ids);
            let mut local_counted = std::mem::take(&mut scratch.local_counted);
            local_counted.refill(f.locals.len(), None);
            // Each row becomes the number of jumps before it.
            let mut running = 0;
            for slot in &mut jumps_before {
                running += *slot;
                *slot = running;
            }
            let mut scan = Scan {
                func: f,
                counted,
                local_counted,
                ownership,
                sizes: sizes.as_slice(),
                child_at,
                child_ids,
                owned: std::mem::take(&mut scratch.owned),
                sites: Vec::new(),
                unclassified: Vec::new(),
                used: std::mem::take(&mut scratch.used),
                pending: std::mem::take(&mut scratch.pending),
                floor: 0,
                jumps: std::mem::take(&mut scratch.jumps),
                diverged: false,
                mentions,
                binders,
                self_params: ownership.get(i),
                binds: std::mem::take(&mut scratch.bound),
                inherits: Vec::new(),
                chain_link: None,
                jumps_before,
                handed_on: Vec::new(),
                field_reads,
                sole_owned: LocalSet::default(),
                moving: Vec::new(),
                escape_except: Vec::new(),
                moved: Vec::new(),
                taken_apart: Vec::new(),
                unboxes: Vec::new(),
                split: Vec::new(),
                parts_apart: Vec::new(),
                boxed: false,
                inherited: Vec::new(),
                plain: std::mem::take(&mut scratch.plain),
                tries: std::mem::take(&mut scratch.tries),
                escaped: std::mem::take(&mut scratch.escaped),
                held: std::mem::take(&mut scratch.held),
                opts,
                lent,
                lends: &answers.lent,
                lent_builds: Vec::new(),
            };
            let n = f.locals.len();
            scan.owned.reset(n);
            scan.used.reset(n);
            scan.plain.reset(n);
            // A multi-entry merged tail-call loop does not balance its entries
            // against each other and only drops unread parameters at entry 0, so
            // `inline_read` must not omit liveness/drops for its parameters
            // when an entry reads only uncounted fields of an owned parameter.
            let multi_entry = match &body.kind {
                ExprKind::Loop { entries } => entries.len() > 1,
                _ => false,
            };
            (opts.sharing | !multi_entry).then(|| scan.plain.extend(f.params.iter().copied()));
            for (k, p) in f.params.iter().enumerate() {
                if plan.params.get(k).copied() == Some(ir::Ownership::Own) && scan.is_counted(*p) {
                    scan.owned.insert(*p);
                }
            }
            // A `let` always owns what it binds, and the scan runs backwards —
            // so the obligations are collected before it, or a use scanned
            // before its binder would not know there was one.
            for &b in &bound {
                scan.plain.insert(b);
                if scan.is_counted(b) {
                    scan.owned.insert(b);
                }
            }
            // A lambda's parameters arrive owned. `middle::closures` does not
            // run on the branch this option serves, so the body is scanned
            // here rather than as a lifted function — and every runtime
            // function that calls a lambda marks what it hands over first.
            if opts.sharing {
                let mut params: Vec<LocalId> = Vec::new();
                typed::walk(body, &mut |e| {
                    if let ExprKind::Lambda { params: ps, .. } = &e.kind {
                        params.extend(ps.iter().copied());
                    }
                });
                for p in params {
                    if scan.is_counted(p) {
                        scan.owned.insert(p);
                    }
                }
                scan.sole_owned = scan.owned.clone();
            }
            // A function that lends its answer hands back words of its
            // argument, and takes no count for them.
            let answers_with = if answers.lent(i).is_some() {
                lent_builds(body, &mut scan.lent_builds);
                Mode::Borrow
            } else {
                Mode::Own
            };
            scan.expr(body, NodeId(0), &mut Live::default(), answers_with);
            // Anything a borrow left pending at the root is dropped before the
            // function returns.
            scan.flush(NodeId(0));
            // An owned parameter nothing reads at all is dropped where it
            // arrives. Liveness is the wrong question here: a `match` that
            // consumes its scrutinee takes it out of the live set, and that is
            // a parameter that *was* read.
            //
            // A self-loop's parameter arrives again on every back edge, so its
            // drop goes at the entry, which runs each round. `lower` emits
            // nothing at a root `Loop`'s own node. A merged group's entries
            // bind every slot they own and don't read (`tail_calls`), so none
            // of its parameters is unread.
            let arrives = match &body.kind {
                ExprKind::Loop { .. } => scan.child(NodeId(0), 0),
                _ => NodeId(0),
            };
            for (k, p) in f.params.iter().enumerate() {
                if plan.params.get(k).copied() == Some(ir::Ownership::Own)
                    && scan.is_counted(*p)
                    && !scan.used.contains(p)
                {
                    scan.sites.push(Site {
                        node: arrives,
                        at: Position::Before,
                        op: RcOp::DecRef,
                        target: Target::Local(*p),
                    });
                }
            }
            plan.sites = scan.sites;
            let mut named = HashSet::default();
            plan.unclassified = scan.unclassified;
            plan.unclassified.retain(|ty| named.insert(*ty));
            plan.inherits = scan.inherits;
            plan.moved = scan.moved;
            plan.moved.sort_unstable();
            plan.moved.dedup();
            plan.taken_apart = scan.taken_apart;
            plan.taken_apart.sort_unstable();
            plan.unboxes = scan.unboxes;
            plan.unboxes.sort_unstable();
            plan.split = scan.split;
            plan.split.sort_unstable();
            plan.parts_apart = scan.parts_apart;
            plan.parts_apart.sort_unstable();
            plan.inherited = scan.inherited;
            plan.inherited.sort_unstable();
            // By node, so `lower` can find one `?`'s list by a binary search
            // and so a plan reads the same way twice. `Scan` keeps the list
            // distinct as it fills it, which is what stops one block being
            // released twice on a failing path.
            order_sites(&mut plan.sites);
            plan.addresses = Addresses {
                body: std::ptr::from_ref(body).addr(),
                named: plan
                    .named()
                    .into_iter()
                    .filter_map(|n| addresses.get(n as usize).map(|&a| (a, NodeId(n))))
                    .collect(),
            };
            plan.addresses.named.sort_unstable();
            scratch.jumps_before = scan.jumps_before;
            scratch.binders = scan.binders;
            scratch.let_bound = bound;
            scratch.addresses = addresses;
            scratch.places = scan.mentions.places;
            scratch.starts = scan.mentions.starts;
            scratch.child_at = scan.child_at;
            scratch.child_ids = scan.child_ids;
            scratch.local_counted = scan.local_counted;
            scratch.owned = scan.owned;
            scratch.used = scan.used;
            scratch.plain = scan.plain;
            scratch.escaped = scan.escaped;
            scratch.pending = scan.pending;
            scratch.jumps = scan.jumps;
            scratch.tries = scan.tries;
            scratch.held = scan.held;
            scratch.bound = scan.binds;
            scratch.sizes = sizes;
            scratch.empty();
        }
        plan
    }
}

/// Puts a function's sites in the order they are emitted in.
///
/// The first two components are the **key** a site is filed under, `(node,
/// position)`, which is what [`FuncPlan::at`] filters on and what `lower`
/// buckets by. The third is the invariant: at one key, **every increment runs
/// before every decrement**.
///
/// That third component is the whole of what makes the release-then-retain
/// class impossible rather than merely absent. A `let` binding nothing reads is
/// dropped at the same `(node, After)` key its initializer's own increments
/// land at, and a plan whose sites ran in push order emitted the drop first —
/// a free, followed by a write through the freed header, on any value whose
/// count was one (`reports/llvm-parallel-listen-fix.md`). The planner was
/// taught to push that drop last; this ordering means no future planner can
/// un-teach it, whatever new statement form or [`Target`] kind arrives.
///
/// **Hoisting increments is unconditionally safe.** An `incref` can never free,
/// so moving one earlier within a single key can only extend a lifetime by a
/// few instructions and never shorten one; no user code runs between the sites
/// at one key, so nothing can observe the difference; and a count that was
/// balanced stays balanced, because only the order of the same operations
/// changed (`check_balance` replays the plan and would say so).
///
/// The sort is stable, so sites that agree on all three components keep the
/// order the scan pushed them in — which is the order two drops of two
/// different values have to keep.
pub fn order_sites(sites: &mut [Site]) {
    sites.sort_by_key(|s| (s.node.0, s.at.ordinal(), matches!(s.op, RcOp::DecRef)));
}

/// The plan-order invariant, asked of the operations emitted at **one key**.
///
/// Answers "is any value released here and then retained here" with the value
/// it happens to, and `None` when the key is sound — a *sentence's worth* of
/// answer rather than an abort, so that a caller can decide what a violation
/// is worth. Generic in the value because the identity that matters is
/// `lower`'s: both [`Target`] kinds resolve to one `ir::ValueId` there, and a
/// drop keyed on a `Local` and the increment that gave that local its count
/// keyed on the `Node` that produced it are two targets naming one block.
///
/// The counterpart of [`order_sites`], and its test: what that sort arranges,
/// this reads back.
pub fn release_then_retain<V: Copy + PartialEq>(ops: &[(RcOp, V)]) -> Option<V> {
    let mut released: Vec<V> = Vec::new();
    ops.iter().find_map(|(op, v)| match op {
        RcOp::DecRef => {
            released.push(*v);
            None
        }
        RcOp::IncRef => released.contains(v).then_some(*v),
    })
}

// ---------------------------------------------------------------------------
// Ownership: a fixpoint over the exact call graph
// ---------------------------------------------------------------------------

/// Which parameters a callee takes a count for.
///
/// A parameter is **borrowed** if the callee neither stores it in a constructed
/// value, nor returns it, nor passes it to a function that owns it. Everything
/// starts borrowed and is promoted, which is the direction that terminates:
/// promotion only ever adds, so the iteration is monotone.
///
/// The call graph is exact, so the answer is a fact rather than an
/// approximation — the whole reason this is worth doing here rather than in a
/// backend.
/// The intrinsic parameters that are **handed over** rather than lent, and the
/// position each is in.
///
/// Under [`Options::sharing`] each of these consumes the argument, so a caller
/// that keeps the value duplicates it and the duplication is a mark the backend
/// can see. Natively `push`, `concat`, `reverse` and `slice` lend their
/// receiver: `cli/runtime/list.rs`'s `append_dest` asks the count at run time,
/// and a count is the thing JavaScript does not have. It does need the other
/// five receivers, which cut or write in place only what the caller gave up,
/// the folds' seed, for the same reason
/// with a count in place of a mark, and `str.show`'s receiver
/// ([`TAKEN_NATIVELY`]).
///
/// Three families:
///
///  * **The fourteen that write into their receiver**, `core/list`'s three
///    splices and `core/map`'s five among them. What they answer is that
///    list, changed, and the caller has no use for the one it passed. A
///    value `core/map` takes out of a node it was handed is then unshared,
///    so a group a `groupBy` grows is pushed onto in place.
///  * **The four folds, and their seed.** A fold answers what its last step
///    returned, and the first step is handed the seed. Borrowed, the runtime
///    had to mark the seed on the way in — `$list_foldCtx`'s
///    `acc = $share(acc)` — and a marked accumulator is a list the first step
///    copies whole. One copy per fold reads as a constant until the fold is
///    inside a walk: `core/buri/ast`'s printer calls `docs` once per
///    declaration, and one copy of everything printed so far, per declaration,
///    is the shape that made printing a schema quadratic.
///  * **`str.show`, natively.** A `Str` renders as itself, and both native
///    backends answer the three words they were handed, with no count of
///    their own. Lent, the answer was a second reference nobody had counted:
///    `ui.rebuild` keying a region on a `Str` read from a signal kept that
///    key, and the read's release freed the block under it.
const TAKEN_BY: &[(&str, usize)] = &[
    ("list.push", 0),
    ("list.concat", 0),
    ("list.reverse", 0),
    ("list.take", 0),
    ("list.drop", 0),
    ("list.slice", 0),
    ("list.insertAt", 0),
    ("list.replaceAt", 0),
    ("list.removeAt", 0),
    ("map.insertAt", 1),
    ("map.replaceAt", 1),
    ("map.removeAt", 1),
    ("map.exchangeAt", 1),
    ("map.putAt", 1),
    ("map.swapRemove", 1),
    ("map.takeAt", 1),
    ("orderedmap.exchangeAt", 1),
    ("list.fold", 2),
    ("list.foldCtx", 3),
    ("list.foldResult", 2),
    ("list.foldResultCtx", 3),
    ("str.show", 0),
];

/// The intrinsic parameters handed over on the **native** branch, the only
/// rows it seeds:
///
///  * **The splices' receiver.** The list `core/map` splices a node's children
///    out of, and the receiver of `core/list`'s three splices, which run the
///    same bodies. The runtime writes into it when it holds the only count
///    (`cli/runtime/splice.rs`), and a write *inside* a list is only invisible
///    when the caller gave that count up. JavaScript's `core/map` splices
///    copy, so they have nothing to mark.
///  * **The item `push` and the two map and list splices store.** The runtime
///    moves it in without a retain of its own, so a caller done with the item
///    hands its count over rather than lending it and releasing it after.
///  * **`take` and `drop`'s receiver.** A list held once is cut in place
///    (`buri_rt_list_take`), so a caller done with it hands its count over.
///  * **`sortBy`'s receiver.** A list held once is sorted in place
///    (`buri_rt_sort_claim`), for the same reason.
///  * **The folds' seed and `str.show`'s receiver**, as [`TAKEN_BY`] says.
///  * **`str.concat`'s receiver.** The join answers it grown in place when it
///    holds the only count, and releases it after copying otherwise. Lent, a
///    caller done with the string released it after the join had retained it
///    for the answer: a pair on every step of a loop that builds a string.
const TAKEN_NATIVELY: &[(&str, usize)] = &[
    ("list.take", 0),
    ("list.sortBy", 0),
    ("list.drop", 0),
    ("map.insertAt", 1),
    ("map.insertAt", 3),
    ("map.replaceAt", 1),
    ("map.replaceAt", 3),
    ("map.removeAt", 1),
    ("map.exchangeAt", 1),
    ("map.exchangeAt", 3),
    ("map.putAt", 1),
    ("map.putAt", 3),
    ("map.swapRemove", 1),
    ("map.takeAt", 1),
    ("orderedmap.exchangeAt", 1),
    ("orderedmap.exchangeAt", 3),
    ("list.insertAt", 0),
    ("list.insertAt", 3),
    ("list.replaceAt", 0),
    ("list.replaceAt", 3),
    ("list.removeAt", 0),
    ("list.push", 2),
    ("list.fold", 2),
    ("list.foldCtx", 3),
    ("list.foldResult", 2),
    ("list.foldResultCtx", 3),
    ("str.show", 0),
    ("str.concat", 0),
];

/// Whether intrinsic `key` keeps its argument `at` natively, so a value read
/// for it is better handed over than lent.
pub fn takes_argument(key: &str, at: usize) -> bool {
    TAKEN_NATIVELY.contains(&(key, at))
}

/// The intrinsic parameters JavaScript **keeps**: the element `push`,
/// `insertAt`, `replaceAt` and `repeat` put in the list they answer, the one
/// `core/map`'s splices put in a node's children, and the value `copyOut`
/// answers as it is, because there is no arena to copy out of.
///
/// Under [`Options::sharing`] only. A caller that keeps the value then holds
/// a second reference to it, and the duplication is the mark that stops a
/// later push through either name from writing into the other.
/// Natively the runtime retains what `repeat` stores, and `copyOut` copies.
const STORED_BY: &[(&str, usize)] = &[
    ("list.push", 2),
    ("list.insertAt", 3),
    ("list.replaceAt", 3),
    ("list.repeat", 1),
    ("map.putAt", 3),
    ("map.insertAt", 3),
    ("map.replaceAt", 3),
    ("map.exchangeAt", 3),
    ("orderedmap.exchangeAt", 3),
    ("alloc.copyOut", 0),
];

/// **A contract with `middle::lower`'s list loops** (`lower/lists.rs`): `fold`
/// and `foldResult` take the seed's count from the caller and give it to the
/// first step. Lent instead, they had to retain it, and the seed's
/// owner and the first step then each held the accumulator: the step's first
/// push into it copied the whole list, once per fold. `core/buri/ast`'s
/// printer folds over every block, pattern and annotation it prints, with
/// everything printed so far as the seed.
/// The intrinsics that answer their receiver grown, in place when it is unique.
fn grows(key: &str) -> bool {
    matches!(key, "list.push" | "list.concat" | "str.concat")
}

/// Whether `f` is one of [`grows`]'s, by [`infer_ownership`]'s table.
fn grower(growers: &Dense<FuncIdx, bool>, f: FuncIdx) -> bool {
    *growers.get(f)
}

/// Each function's ownership row: one entry per parameter.
pub type Own = Dense<FuncIdx, Vec<ir::Ownership>>;

/// [`call_graph`]'s influence list.
type Deps = Dense<FuncIdx, Vec<FuncIdx>>;

/// What a body says of its own effects, before its callees' are known; `None`
/// for a function with no body. [`infer_effects`] closes it over the calls.
type Effects = Dense<FuncIdx, Option<BodyEffects>>;

struct BodyEffects {
    purity: ir::Purity,
    aborts: bool,
    /// Every function it calls or jumps into, whose effects are its own.
    calls: Vec<FuncIdx>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the program, its call graph and what the graph's walk read of each body"
)]
fn infer_ownership(
    program: &Program,
    counted: &mut dyn Counted,
    opts: &Options,
    deps: &Deps,
    order: &super::Components<FuncIdx>,
    fixed: &Fixed,
    shapes: &Dense<FuncIdx, Shape<'_>>,
    pieces: Option<&Dense<FuncIdx, bool>>,
    held: &[u64],
) -> Own {
    let mut own: Own = program.funcs.map(|f| {
        f.params
            .iter()
            .map(|p| {
                let ty = f.locals.get(*p).ty;
                // A value with no count to take is `Own` by convention and
                // costs nothing either way; saying `Borrow` would make a
                // backend's signature depend on the classifier's uncertainty.
                match counted.counted(&ty) {
                    Answer::Yes => ir::Ownership::Borrow,
                    _ => ir::Ownership::Own,
                }
            })
            .collect()
    });
    // An intrinsic borrows what it is given (see the module docs), so its row
    // never moves — except for the parameters seeded owned before the
    // fixpoint so that callers are promoted against them: under `sharing`,
    // [`TAKEN_BY`]'s and [`STORED_BY`]'s, and natively [`TAKEN_NATIVELY`]'s.
    for (i, f) in program.funcs.entries() {
        let FuncKind::Intrinsic(key) = &f.kind else {
            continue;
        };
        let rows: &[&[(&str, usize)]] = if opts.sharing {
            &[TAKEN_BY, STORED_BY]
        } else {
            &[TAKEN_NATIVELY]
        };
        let row = own.get_mut(i);
        for (_, at) in rows
            .iter()
            .flat_map(|r| r.iter())
            .filter(|(k, _)| *k == key.as_str())
        {
            *row.get_mut(*at)
                .or_ice("`TAKEN_BY` names a parameter the intrinsic has") = ir::Ownership::Own;
        }
    }
    for (i, s) in fixed {
        own.get_mut(*i).clone_from(&s.params);
    }
    // The fixpoint is monotone — a parameter only ever moves `Borrow -> Own`,
    // and never back — so its answer is the same whatever order the rules are
    // applied in. The old loop applied them to the whole program on every pass,
    // which is `O(functions × call depth)`: a promotion propagates one call
    // edge per pass, so a deep program was walked whole, many times.
    //
    // Instead walk the call graph's strongly connected components in reverse
    // topological order. When an SCC is reached every SCC it depends on is
    // already final, so it converges against fixed inputs and is never revisited
    // — and a function that calls nothing recursive is one component that
    // settles in a single pass. `super::strongly_connected` yields the
    // components callees-first, which is the order this needs.
    let mut members: Vec<Member> = Vec::new();
    // What one body consumes, emptied for the next.
    let mut consumed = LocalSet::default();
    for scc in order.iter() {
        // A function with no body consumes nothing and jumps nowhere, so its
        // row is final as seeded.
        members.clear();
        members.extend(scc.iter().filter_map(|&index| {
            let func = program.funcs.get(index);
            func.body()
                .filter(|_| !fixed.contains_key(&index))
                .map(|body| Member {
                    index,
                    func,
                    body,
                    shape: shapes.get(index),
                    held: held.get(index.index()).copied().unwrap_or(0),
                })
        }));
        // A non-recursive singleton reads only rows that are already final, so
        // one evaluation is its fixed point: a second pass would read the same
        // inputs and change nothing.
        if settles_once(deps, scc).is_some() {
            for &m in &members {
                promote_consuming(counted, m, &mut own, pieces, &mut consumed);
            }
            continue;
        }
        converge_scc(counted, &members, &mut own, pieces, &mut consumed);
    }
    own
}

/// A function of a component that has a body: all the ownership rules read.
#[derive(Clone, Copy)]
struct Member<'p> {
    index: FuncIdx,
    func: &'p Func,
    body: &'p Expr,
    shape: &'p Shape<'p>,
    /// [`Handed::held`]'s mask for it.
    held: u64,
}

/// What [`call_graph`]'s walk of a body reads for the ownership rules, so
/// they don't walk the body again for it.
#[derive(Default)]
struct Shape<'p> {
    /// Whether the body holds a `Continue`, without which
    /// [`loop_variables_taken`] finds nothing in it.
    jumps: bool,
    /// Natively, [`Grew`]'s growths and updated locals, in walk order.
    grown: Vec<(LocalId, &'p Expr)>,
    bases: Vec<LocalId>,
    /// For [`infer_lent`]: the functions the body uses as values, and
    /// whether it holds a Result `?`.
    valued: Vec<FuncIdx>,
    throws: bool,
}

/// The one member of a component that is not recursive, which reads only rows
/// already final when the component is reached, so one evaluation is its
/// fixed point.
fn settles_once(deps: &Deps, scc: &[FuncIdx]) -> Option<FuncIdx> {
    match scc {
        &[only] if !deps.get(only).contains(&only) => Some(only),
        _ => None,
    }
}

/// The call graph the ownership fixpoint closes over, as an influence list:
/// `deps[i]` names every function whose row can change `i`'s.
///
/// Two facts flow between functions. A body's consuming uses read the ownership
/// of the callees it hands values to and of the loop it jumps into, so a callee
/// influences its caller (`i -> callee`, `i -> target`). And a `Continue` into
/// another function promotes *that* function's loop variable against the
/// jumping function's own row, so the source influences the target
/// (`target -> i`). The second edge is what puts a `Continue` and its target in
/// one component: a cross-function jump is always a cycle here, so its two ends
/// converge together rather than one being finalized before the other.
///
/// The same walk reads each body's own [`Effects`].
///
/// A function in `fixed` is walked for neither: its answers are known, so
/// nothing it reads can change them.
fn call_graph<'p>(
    program: &'p Program,
    fixed: &Fixed,
    pieces: Option<&Dense<FuncIdx, bool>>,
    mut handed: Option<&mut Handed>,
) -> (Deps, Effects, Dense<FuncIdx, Shape<'p>>) {
    let mut deps: Deps = program.funcs.map(|_| Vec::new());
    let mut effects: Effects = program.funcs.map(|_| None);
    let mut shapes: Dense<FuncIdx, Shape<'p>> = program.funcs.map(|_| Shape::default());
    let mut made = LocalSet::default();
    for (i, f) in program.funcs.entries() {
        let Some(body) = f.body().filter(|_| !fixed.contains_key(&i)) else {
            continue;
        };
        if handed.is_some() {
            made.reset(f.locals.len());
        }
        crate::profile::work(crate::profile::Work::BodiesWalkedForCallsAndEffects, 1);
        let mut fx = BodyEffects {
            purity: ir::Purity::Pure,
            aborts: false,
            calls: Vec::new(),
        };
        let shape = shapes.get_mut(i);
        typed::walk(body, &mut |e| match &e.kind {
            ExprKind::CallFunc { func, args } => {
                deps.get_mut(i).push(*func);
                fx.calls.push(*func);
                if let Some(h) = handed.as_deref_mut() {
                    h.add(*func, args, &made);
                }
            }
            ExprKind::Continue { func, .. } => {
                let target = func.unwrap_or(i);
                deps.get_mut(i).push(target);
                deps.get_mut(target).push(i);
                fx.calls.extend(*func);
                shape.jumps = true;
            }
            // `let n = r.push(..);`, as `(n, r)`, for [`Grew`].
            ExprKind::Block { stmts, .. } => {
                if let Some(g) = pieces {
                    let made = handed.is_some().then_some(&mut made);
                    grown_in(stmts, g, &mut shape.grown, made);
                }
            }
            ExprKind::StructUpdate { base, .. } => {
                if let (Some(_), ExprKind::Local(l)) = (pieces, &base.kind) {
                    shape.bases.push(*l);
                }
            }
            // An indirect call reaches a code pointer this pass cannot name, so
            // it is whatever the worst function in the program is.
            ExprKind::CallValue { .. } | ExprKind::CallTrait { .. } => {
                fx.purity = ir::Purity::Effectful;
                fx.aborts = true;
            }
            ExprKind::Intrinsic { name, .. } => {
                fx.purity = worse(fx.purity, intrinsic_purity(name));
                if name.as_str().starts_with("contract.") {
                    fx.aborts = true;
                }
            }
            ExprKind::CtxGet { .. } | ExprKind::CtxLit { .. } | ExprKind::CtxCall { .. } => {
                fx.purity = ir::Purity::Effectful;
            }
            // Division by zero aborts (SPEC 6.9), and so does an exhausted
            // allocation budget, and integer overflow (SPEC 6.2).
            ExprKind::Prim { op, prim, .. } => {
                fx.aborts |= match op {
                    typed::PrimOp::Div | typed::PrimOp::Rem => true,
                    typed::PrimOp::Add | typed::PrimOp::Sub | typed::PrimOp::Mul => {
                        prim.is_integer()
                    }
                    _ => false,
                };
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Neg,
                prim,
                ..
            } => fx.aborts |= prim.prim().is_integer(),
            ExprKind::Array { .. } | ExprKind::Template { .. } => {
                fx.purity = worse(fx.purity, ir::Purity::Allocating);
            }
            ExprKind::FuncRef(g) | ExprKind::Closure { func: g, .. } => shape.valued.push(*g),
            ExprKind::Try {
                kind: OptionOrResult::Result,
                ..
            } => shape.throws = true,
            _ => {}
        });
        *effects.get_mut(i) = Some(fx);
    }
    for row in deps.iter_mut() {
        row.sort_unstable();
        row.dedup();
    }
    (deps, effects, shapes)
}

/// Each `let n = r.push(..);` among `stmts`, as `(n, r)`: a name for the
/// result of a growth, and what was grown.
///
/// Each `let x = ..;` among them that names a value just made, rather than
/// a name or a read out of one, also puts `x` in `made`, for [`kept`].
fn grown_in<'p>(
    stmts: &'p [Stmt],
    growers: &Dense<FuncIdx, bool>,
    out: &mut Vec<(LocalId, &'p Expr)>,
    mut made: Option<&mut LocalSet>,
) {
    for st in stmts {
        let Stmt::Let { pattern, value, .. } = st else {
            continue;
        };
        let typed::PatKind::Bind { local, sub: None } = &pattern.kind else {
            continue;
        };
        if let (Some(m), false) = (made.as_deref_mut(), is_name_or_read(&value.kind)) {
            m.insert(*local);
        }
        if let ExprKind::CallFunc { func, args } = &value.kind {
            if let (true, Some(r)) = (grower(growers, *func), args.first()) {
                out.push((*local, r));
            }
        }
    }
}

/// One function's consuming pass: promotes every borrowed parameter the body
/// consumes, reading the ownership rows the body's calls and jumps depend on.
/// Returns whether it moved anything.
fn promote_consuming(
    counted: &mut dyn Counted,
    Member {
        index: i,
        func: f,
        body,
        shape,
        held,
    }: Member,
    own: &mut Own,
    pieces: Option<&Dense<FuncIdx, bool>>,
    consumed: &mut LocalSet,
) -> bool {
    // With nothing borrowed there is nothing to promote.
    if !own.get(i).contains(&ir::Ownership::Borrow) {
        return false;
    }
    let room = consumed.capacity();
    consumed.reset(f.locals.len());
    grown(consumed.capacity() > room);
    let grew = Grew {
        grown: &shape.grown,
        bases: &shape.bases,
    };
    collect_consuming(body, own, counted, i, consumed, pieces, &grew);
    let row = own.get(i);
    let promoted: Vec<ir::Ownership> = f
        .params
        .iter()
        .zip(row.iter())
        .enumerate()
        .map(|(k, (p, o))| {
            // Only worth asking where callers mostly hand it a value they
            // keep: [`Handed`] says why.
            let mut stored_sometimes = || {
                let kept = held.checked_shr(k as u32).unwrap_or(0) & 1 == 1;
                pieces.filter(|_| kept).is_some_and(|g| {
                    let mut walk = Stores {
                        names: vec![*p],
                        locals: &f.locals,
                        counted: &mut *counted,
                        own,
                        growers: g,
                        self_index: i,
                        stores: 0,
                        other: false,
                    };
                    let always = walk.go(body, Use::Bail);
                    (walk.stores > 0) & !walk.other & !always
                })
            };
            if *o == ir::Ownership::Borrow && consumed.contains(p) && !stored_sometimes() {
                ir::Ownership::Own
            } else {
                *o
            }
        })
        .collect();
    let slot = own.get_mut(i);
    if *slot == promoted {
        return false;
    }
    *slot = promoted;
    true
}

/// What a program's direct calls hand each parameter, for [`Stores`]: a
/// parameter stored on only some paths stays borrowed only when its callers
/// mostly hand it a value they keep.
///
/// Borrowed, a caller handing a value that dies at the call releases it
/// after the call, and the store retains it: two operations of code where
/// handing it owned takes none. `report(ctx, p, span, "message")` is called
/// with a fresh message at every site, and borrowing `message` only added
/// code. `appendUnique(ctx, values, term)` is handed a name for a piece of
/// the caller's parameter, which owned it had to retain.
///
/// A build sharing units doesn't ask: a function's answers there follow from
/// its key alone, and what its callers hand it isn't in the key.
struct Handed {
    /// Where each function's parameters start in `net`, and how many of them
    /// it tallies: the first 64, and none of a function without a body, whose
    /// answers are given rather than inferred.
    at: Dense<FuncIdx, (usize, usize)>,
    /// For each parameter, the calls handing it a value they keep less the
    /// calls handing it one that dies at the call.
    net: Vec<i32>,
}

impl Handed {
    fn new(program: &Program) -> Handed {
        let mut n = 0;
        let at = program.funcs.map(|f| {
            let len = f.body().map_or(0, |_| f.params.len().min(64));
            n += len;
            (n - len, len)
        });
        Handed {
            at,
            net: vec![0; n],
        }
    }

    /// One call of `func` with `args`: see [`kept`].
    fn add(&mut self, func: FuncIdx, args: &[Expr], made: &LocalSet) {
        let (at, len) = *self.at.get(func);
        let net = self.net.get_mut(at..at + len).unwrap_or_default();
        for (n, a) in net.iter_mut().zip(args) {
            *n += if kept(a, made) { 1 } else { -1 };
        }
    }

    /// Each function's mask: bit `k` where more calls hand parameter `k` a
    /// value they keep than one that dies at the call.
    fn held(&self) -> Dense<FuncIdx, u64> {
        self.at.map(|&(at, len)| {
            self.net
                .iter()
                .skip(at)
                .take(len)
                .enumerate()
                .fold(0, |m, (k, n)| m | (u64::from(*n > 0) << k))
        })
    }
}

/// Whether the caller keeps an argument past the call: a read out of a
/// name, or a name, but not one `made` holds: a `let` naming a value just
/// made, which is most often made for the call.
fn kept(a: &Expr, made: &LocalSet) -> bool {
    match &a.kind {
        ExprKind::Local(l) => !made.contains(l),
        k => is_name_or_read(k),
    }
}

/// Whether an expression is a name, or a read out of one.
fn is_name_or_read(k: &ExprKind) -> bool {
    matches!(
        k,
        ExprKind::Local(_)
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::CtxGet { .. }
    )
}

/// How the value an expression answers is used, for [`Stores`].
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Put into something that outlives the expression: a construction, an
    /// update, or the element a push adds.
    Store,
    /// Only read.
    Read,
    /// Anything else that takes it: returned, bound by a `let`, taken apart
    /// by a `match`, captured, or handed to an owning parameter.
    Bail,
}

/// Natively, whether a parameter is **stored on some paths and dropped on
/// the others**, which keeps it borrowed although the body consumes it.
///
/// `appendUnique(ctx, values, value)` pushes `value` only when `values`
/// doesn't hold it yet. Owned, every caller hands it a count, so a caller
/// passing a piece of its own parameter owned that one too, and a fold over
/// records owned each record it passed a field of: it retained each whole
/// record to release it again. Borrowed, the push retains `value`, and only
/// a caller passing a value it no longer needs pays for that, with a release
/// after the call. So only a parameter its callers mostly hand a value they
/// keep is asked about ([`Handed`]).
///
/// Only a parameter whose every taking use is a store, and that some path
/// through the body never stores, stays borrowed. A store is a name for the
/// parameter as an element of a construction, an update's field, or what a
/// push adds. A name for it is the parameter, a name a `match` on a name
/// binds out of it, or a `let` of a name: the inliner pastes
/// `appendUnique` into its caller as `match (term) { .Var(v) => { let value
/// = v; .. } }`. Anything else that takes one promotes the parameter as
/// before: a growth or an update of it wants it unique, which a borrow
/// can't be. So does building a value of the type of a name for it, whose
/// block a dying name would give ([`Stores::rebuilt`]).
struct Stores<'a> {
    /// The parameter, then each name for it, as the walk meets them.
    names: Vec<LocalId>,
    locals: &'a typed::Locals,
    counted: &'a mut dyn Counted,
    own: &'a Own,
    growers: &'a Dense<FuncIdx, bool>,
    self_index: FuncIdx,
    /// How many stores of the parameter the walk met.
    stores: usize,
    /// Whether it met a use that takes the parameter other than a store.
    other: bool,
}

impl Stores<'_> {
    /// Walks `e`, whose value is used as `how`. Answers whether every path
    /// through `e` stores the parameter.
    fn go(&mut self, e: &Expr, how: Use) -> bool {
        // Once another use is met the answer is known: the rest is not
        // walked.
        if self.other {
            return false;
        }
        let named = |e: &Expr, names: &[LocalId]| matches!(e.kind, ExprKind::Local(l) if names.contains(&l));
        // A piece of a name, handed on: `.Some(r.name)`.
        self.other |= (how != Use::Read)
            & !named(e, &self.names)
            & field_root(e).is_some_and(|r| self.names.contains(&r));
        match &e.kind {
            ExprKind::Local(l) if self.names.contains(l) => {
                self.stores += usize::from(how == Use::Store);
                self.other |= how == Use::Bail;
                how == Use::Store
            }
            ExprKind::Block { stmts, tail } => {
                let mut always = false;
                for st in stmts {
                    always |= match st {
                        Stmt::Let { pattern, value, .. } if named(value, &self.names) => {
                            self.name(pattern);
                            false
                        }
                        Stmt::Let { value: x, .. } | Stmt::Expr(x) => self.go(x, Use::Bail),
                    };
                }
                tail.iter().fold(always, |a, t| self.go(t, how) | a)
            }
            ExprKind::If { cond, then, else_ } => {
                let c = self.go(cond, Use::Read);
                let t = self.go(then, how);
                c | (t & self.go(else_, how))
            }
            ExprKind::Match { scrutinee, arms } => {
                let s = if named(scrutinee, &self.names) {
                    arms.iter().for_each(|a| self.name(&a.pattern));
                    false
                } else {
                    self.go(scrutinee, Use::Bail)
                };
                let mut every = true;
                for a in arms {
                    a.guard.iter().for_each(|g| {
                        self.go(g, Use::Read);
                    });
                    every &= self.go(&a.body, how);
                }
                s | every
            }
            // Later entries run only when a jump reaches them.
            ExprKind::Loop { entries } => {
                let always: Vec<bool> = entries.iter().map(|x| self.go(x, how)).collect();
                always.first() == Some(&true)
            }
            // The right side runs only sometimes.
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                let always = self.go(lhs, Use::Read);
                self.go(rhs, Use::Read);
                always
            }
            ExprKind::CallFunc { func, args } => {
                let row = self.own.get(*func);
                let grows = grower(self.growers, *func);
                self.args(args, |k| match row.get(k) {
                    Some(ir::Ownership::Borrow) => Use::Read,
                    _ if grows && k > 0 => Use::Store,
                    _ => Use::Bail,
                })
            }
            ExprKind::Continue { func, args, .. } => {
                let row = self.own.get(func.unwrap_or(self.self_index));
                self.args(args, |k| match row.get(k) {
                    Some(ir::Ownership::Borrow) => Use::Read,
                    _ => Use::Bail,
                })
            }
            ExprKind::StructLit { fields: args, .. }
            | ExprKind::EnumLit { args, .. }
            | ExprKind::Tuple(args)
            | ExprKind::Array { elems: args, .. } => {
                self.other |= self.rebuilt(e);
                self.args(args, |_| Use::Store)
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                self.other |= self.rebuilt(e);
                let based = self.go(base, Use::Bail);
                updates
                    .iter()
                    .fold(based, |a, (_, u)| self.go(u, Use::Store) | a)
            }
            // What an indirect call, a closure, a context or a `?` is
            // handed, it takes.
            ExprKind::CallValue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::Try { .. } => kids(e).iter().fold(false, |a, k| self.go(k, Use::Bail) | a),
            _ => kids(e).iter().fold(false, |a, k| self.go(k, Use::Read) | a),
        }
    }

    /// Whether `e` builds a value of the type of a name for the parameter.
    /// Owned, a name that dies there gives the new value its block, so a
    /// step down a tree that rebuilds the node it took apart allocates
    /// nothing: borrowed, `treap`'s `increment` copied every node on the
    /// path and ran 2.8 times as long.
    fn rebuilt(&self, e: &Expr) -> bool {
        self.names.iter().any(|n| self.locals.get(*n).ty == e.ty)
    }

    /// Adds the names `p` binds out of a name for the parameter. One with no
    /// count holds nothing of the parameter, so it stays out.
    fn name(&mut self, p: &Pattern) {
        let mut bound = Vec::new();
        p.binds(&mut bound);
        let Stores {
            names,
            locals,
            counted,
            ..
        } = self;
        names.extend(
            bound
                .into_iter()
                .filter(|b| counted.counted(&locals.get(*b).ty) != Answer::No),
        );
    }

    /// Walks each argument, used as `how` says for its place. Answers
    /// whether any of them stores the parameter on every path.
    fn args(&mut self, args: &[Expr], how: impl Fn(usize) -> Use) -> bool {
        args.iter()
            .enumerate()
            .fold(false, |a, (k, x)| self.go(x, how(k)) | a)
    }
}

/// The local fixpoint over one strongly connected component, against the
/// already-final rows of everything it calls. Every source of a promoting
/// `Continue` shares its target's component (`call_graph`), so the
/// loop-variable rule need only walk this component's own functions.
fn converge_scc(
    counted: &mut dyn Counted,
    scc: &[Member],
    own: &mut Own,
    pieces: Option<&Dense<FuncIdx, bool>>,
    consumed: &mut LocalSet,
) {
    loop {
        let mut changed = false;
        for &m in scc {
            changed |= promote_consuming(counted, m, own, pieces, consumed);
        }
        for (target, k) in loop_variables_taken(own, scc, pieces.is_some()) {
            match own.get_mut(target).get_mut(k) {
                Some(o) if *o == ir::Ownership::Borrow => {
                    *o = ir::Ownership::Own;
                    changed = true;
                }
                _ => {}
            }
        }
        if !changed {
            return;
        }
    }
}

/// The loop variables a `Continue` hands a value the iteration will not
/// outlive, as `(function, parameter)` pairs.
///
/// A **borrowed** parameter is one the caller keeps a count for across the
/// whole call. That covers an argument passed straight through — the loop's
/// `Continue(acc, xs)` with `xs` unchanged, which the module header says costs
/// nothing — and it covers nothing else: a value this iteration built has no
/// owner left the moment the jump is taken, and the drop the borrow convention
/// puts before the back edge frees the next iteration's variable.
/// `middle/rc.rs`'s own `a_jump_owns_what_it_did_not_pass_through` is that
/// shape; `stepV` below was the program.
///
/// It also covers a **piece of** a borrowed parameter: a name a `match` binds
/// out of a field, tuple index or element read of one, such as `child` in
/// `match (n.children[at]) { .Some(child) => lookup(child, key) }`. The caller's
/// count on the parameter holds everything reachable from it for the whole
/// call, and the next iteration's borrowed variable is held the same way, so a
/// descent down a tree borrows the whole way rather than retaining each node
/// it passes through and releasing the one before.
///
/// Natively, so is a name bound out of an element of a tuple the `match` is
/// on, where that element is such a read: `(.N(x), .N(y)) => order(x, y)`
/// in a comparison that matches on `(a, b)` ([`Scan::lent_tuple`]).
fn loop_variables_taken(own: &Own, scc: &[Member], native: bool) -> Vec<(FuncIdx, usize)> {
    let mut out: Vec<(FuncIdx, usize)> = Vec::new();
    // A body with no `Continue` hands nothing on, so it isn't walked.
    for &Member {
        index: i,
        func: f,
        body,
        ..
    } in scc.iter().filter(|m| m.shape.jumps)
    {
        crate::profile::work(crate::profile::Work::BodiesWalkedForLoopVariables, 1);
        let row = own.get(i);
        let mut lent: HashSet<LocalId> = f
            .params
            .iter()
            .zip(row.iter())
            .filter(|(_, o)| **o == ir::Ownership::Borrow)
            .map(|(p, _)| *p)
            .collect();
        // Pre-order, so an outer `match` lends its names before an inner one
        // reads them.
        typed::walk(body, &mut |e| match &e.kind {
            ExprKind::Match { scrutinee, arms } => {
                let lend = |p: &Pattern, lent: &mut HashSet<LocalId>| {
                    let (mut bound, mut fresh) = (Vec::new(), Vec::new());
                    p.binds(&mut bound);
                    p.fresh_binds(&mut fresh);
                    lent.extend(bound.into_iter().filter(|b| !fresh.contains(b)));
                };
                if projection_root(scrutinee).is_some_and(|r| lent.contains(&r)) {
                    for a in arms {
                        lend(&a.pattern, &mut lent);
                    }
                } else if let (ExprKind::Tuple(elems), true) = (&scrutinee.kind, native) {
                    for a in arms {
                        let PatKind::Tuple(ps) = &a.pattern.kind else {
                            continue;
                        };
                        for (p, e) in ps.iter().zip(elems) {
                            if projection_root(e).is_some_and(|r| lent.contains(&r)) {
                                lend(p, &mut lent);
                            }
                        }
                    }
                }
            }
            ExprKind::Continue { func, args, .. } => {
                let target = func.unwrap_or(i);
                for (k, a) in args.iter().enumerate() {
                    let through = matches!(&a.kind, ExprKind::Local(l) if lent.contains(l));
                    if !through {
                        out.push((target, k));
                    }
                }
            }
            _ => {}
        });
    }
    out
}

/// The local a chain of field, tuple index and element reads starts at:
/// `n`, `n.children`, `n.children[at]`. The value read is words of that
/// local's blocks, with no count of its own.
fn projection_root(e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field { base, .. }
        | ExprKind::TupleIndex { base, .. }
        | ExprKind::Index { base, .. } => projection_root(base),
        _ => None,
    }
}

/// Which functions **lend their answer**: each returns words of one parameter
/// it borrows, with no count of its own, and the caller treats the call as a
/// projection of that argument ([`Scan::lent_call`]). `OrderedMap.get`'s
/// descent is the shape:
///
/// ```buri
/// fn lookup(n: Node<K, V>, key: K): Option<V> {
///     let (at, found) = seek(n.keys, key, 0);
///     match (n.children[under(at, found)]) {
///         .None => if (found) { n.values[at] } else { .None },
///         .Some(child) => lookup(child, key),
///     }
/// }
/// ```
///
/// It is a loop and is never inlined, so a retain at its return and a
/// release in the caller were paid on every lookup, even one that only reads
/// what it found.
///
/// A function lends its answer out of parameter `p` when `p` is borrowed, it
/// answers a counted type, and every tail is one of:
///
/// - a projection of `p` or of a name a `match` binds out of one;
/// - a call to a lending function, or a jump back to the top of its own
///   loop, whose argument in the lending place is such a projection;
/// - a variant with no counted payload.
///
/// None of those names is one the function owns, so nothing it releases
/// before it returns holds what it answers. A `Result` `?` would hand back
/// an error with a count of its own, so a body with one lends nothing, and
/// neither does a merged group's loop, which is entered by a jump rather
/// than a call, or a function used as a value, whose callers own what it
/// answers.
///
/// Decided here, across the whole program, because a caller is lowered in a
/// unit of its own and has to agree with the callee about who holds the
/// count. It is the greatest answer: every candidate starts out lending, and
/// stops when one of its tails needs a call that doesn't, until nothing
/// changes. A function in `fixed` answers as `fixed` says.
fn infer_lent(
    program: &Program,
    counted: &mut dyn Counted,
    opts: &Options,
    own: &Own,
    fixed: &Fixed,
    shapes: &Dense<FuncIdx, Shape<'_>>,
    used: &[FuncIdx],
) -> Dense<FuncIdx, Option<usize>> {
    let mut lent: Dense<FuncIdx, Option<usize>> = program.funcs.map(|_| None);
    if opts.sharing {
        return lent;
    }
    for (i, s) in fixed {
        *lent.get_mut(*i) = s.lent;
    }
    // The first answer trusts every call to lend from any argument, and
    // picks the first borrowed parameter the other tails allow.
    let trusting =
        |_: FuncIdx, args: &[Expr], names: &[LocalId]| args.iter().any(|a| rooted(a, names));
    // A function used as a value is called through a code pointer, or
    // straight from a list's loop (`lower::lists`), by a caller that owns
    // what it answers. Neither is a candidate, and nor is a function in
    // `fixed`. `used` names those the bodies of `fixed`, which aren't here,
    // use as values.
    let valued: HashSet<FuncIdx> = fixed
        .keys()
        .chain(used)
        .chain(shapes.iter().flat_map(|s| &s.valued))
        .copied()
        .collect();
    let mut candidates: Vec<(FuncIdx, usize)> = Vec::new();
    let mut names: Vec<LocalId> = Vec::new();
    for (i, f) in program.funcs.entries() {
        let Some(body) = f.body().filter(|_| !valued.contains(&i)) else {
            continue;
        };
        if counted.counted(&f.ret) != Answer::Yes
            || matches!(&body.kind, ExprKind::Loop { entries } if entries.len() > 1)
        {
            continue;
        }
        let row = own.get(i);
        let found = f.params.iter().enumerate().position(|(k, p)| {
            names.clear();
            names.push(*p);
            row.get(k).copied() == Some(ir::Ownership::Borrow)
                && lends_tails(body, k, &mut names, counted, &trusting)
        });
        let Some(k) = found else {
            continue;
        };
        if !shapes.get(i).throws {
            candidates.push((i, k));
            *lent.get_mut(i) = Some(k);
        }
    }
    loop {
        let mut dropped = Vec::new();
        for &(i, k) in &candidates {
            let f = program.funcs.get(i);
            let (true, Some(body), Some(p)) = (lent.get(i).is_some(), f.body(), f.params.get(k))
            else {
                continue;
            };
            names.clear();
            names.push(*p);
            let lends = |g: FuncIdx, args: &[Expr], names: &[LocalId]| {
                lent.get(g)
                    .and_then(|q| args.get(q))
                    .is_some_and(|a| rooted(a, names))
            };
            if !lends_tails(body, k, &mut names, counted, &lends) {
                dropped.push(i);
            }
        }
        if dropped.is_empty() {
            return lent;
        }
        for i in dropped {
            *lent.get_mut(i) = None;
        }
    }
}

/// Whether a call to a function with these arguments lends out of one of
/// these names ([`lends_tails`]).
type Lends<'a> = dyn Fn(FuncIdx, &[Expr], &[LocalId]) -> bool + 'a;

/// Whether `e` is a projection of one of `names` ([`projection_root`]).
fn rooted(e: &Expr, names: &[LocalId]) -> bool {
    projection_root(e).is_some_and(|r| names.contains(&r))
}

/// Whether every tail of `e` lends out of parameter `at`, whose value and the
/// names bound out of it so far are `names` ([`infer_lent`]). `calls`
/// answers whether a call to a function with these arguments lends out of
/// one of `names`.
fn lends_tails(
    e: &Expr,
    at: usize,
    names: &mut Vec<LocalId>,
    counted: &mut dyn Counted,
    calls: &Lends<'_>,
) -> bool {
    match &e.kind {
        ExprKind::Block {
            stmts,
            tail: Some(t),
        } => {
            // A `let` of a projection of one of `names`, or of a call that
            // lends out of one, binds more of them: `Scan::aliases` holds
            // each with no count of its own.
            let before = names.len();
            for s in stmts {
                let Stmt::Let { pattern, value, .. } = s else {
                    continue;
                };
                if lent_value(value, names, calls) {
                    let (mut bound, mut fresh) = (Vec::new(), Vec::new());
                    pattern.binds(&mut bound);
                    pattern.fresh_binds(&mut fresh);
                    names.extend(bound.into_iter().filter(|b| !fresh.contains(b)));
                }
            }
            let ok = lends_tails(t, at, names, counted, calls);
            names.truncate(before);
            ok
        }
        ExprKind::If { then, else_, .. } => {
            lends_tails(then, at, names, counted, calls)
                && lends_tails(else_, at, names, counted, calls)
        }
        ExprKind::Match { scrutinee, arms } => {
            let binds = lent_value(scrutinee, names, calls);
            arms.iter().all(|a| {
                let before = names.len();
                if binds {
                    let (mut bound, mut fresh) = (Vec::new(), Vec::new());
                    a.pattern.binds(&mut bound);
                    a.pattern.fresh_binds(&mut fresh);
                    names.extend(bound.into_iter().filter(|b| !fresh.contains(b)));
                }
                let ok = lends_tails(&a.body, at, names, counted, calls);
                names.truncate(before);
                ok
            })
        }
        ExprKind::Loop { entries } => entries
            .iter()
            .all(|x| lends_tails(x, at, names, counted, calls)),
        ExprKind::Local(_)
        | ExprKind::Field { .. }
        | ExprKind::TupleIndex { .. }
        | ExprKind::Index { .. } => rooted(e, names),
        ExprKind::CallFunc { func, args } => calls(*func, args, names),
        ExprKind::Continue {
            func: None, args, ..
        } => args.get(at).is_some_and(|a| rooted(a, names)),
        // A value built here out of what the other tails may answer: its
        // words are those of `names`, and it holds no count of its own. Not
        // where a part is boxed, which is a block this function allocates.
        ExprKind::StructLit { .. } | ExprKind::EnumLit { .. } | ExprKind::Tuple(_) => {
            if matches!(e.kind, ExprKind::EnumLit { ref args, .. } if !args.is_empty())
                && counted.is_pointer_niche(&e.ty)
            {
                return false;
            }
            kids(e).into_iter().all(|a| {
                counted.counted(&a.ty) == Answer::No
                    || (!counted.boxes(&e.ty, &a.ty) && lends_tails(a, at, names, counted, calls))
            })
        }
        _ => false,
    }
}

/// The values a lending function builds on its tails, by address: the
/// constructs [`lends_tails`] let through, and those nested in them.
fn lent_builds(e: &Expr, out: &mut Vec<usize>) {
    match &e.kind {
        ExprKind::Block { tail: Some(t), .. } => lent_builds(t, out),
        ExprKind::If { then, else_, .. } => {
            lent_builds(then, out);
            lent_builds(else_, out);
        }
        ExprKind::Match { arms, .. } => arms.iter().for_each(|a| lent_builds(&a.body, out)),
        ExprKind::Loop { entries } => entries.iter().for_each(|x| lent_builds(x, out)),
        ExprKind::StructLit { .. } | ExprKind::EnumLit { .. } | ExprKind::Tuple(_) => {
            out.push(std::ptr::from_ref(e).addr());
            kids(e).into_iter().for_each(|k| lent_builds(k, out));
        }
        _ => {}
    }
}

/// Whether a `let` of `value` binds words of one of `names` with no count
/// of its own: a projection of one, or a call that lends out of one, seen
/// through blocks with nothing but a tail ([`lends_tails`]).
fn lent_value(value: &Expr, names: &[LocalId], calls: &Lends<'_>) -> bool {
    match &value.kind {
        ExprKind::Block {
            stmts,
            tail: Some(t),
        } if stmts.is_empty() => lent_value(t, names, calls),
        ExprKind::CallFunc { func, args } => calls(*func, args, names),
        _ => rooted(value, names),
    }
}

/// What [`call_graph`] found once for every round of [`collect_consuming`].
struct Grew<'a, 'e> {
    grown: &'a [(LocalId, &'e Expr)],
    bases: &'a [LocalId],
}

/// A `let` or a `match` that kept none of what it binds when
/// [`collect_consuming`] reached it, with the value it takes if it ever does.
enum Waiting<'e> {
    Let(&'e typed::Pattern, &'e Expr),
    Match(&'e [typed::Arm], &'e Expr),
    /// Element `k` of a match's tuple scrutinee, taken once an arm keeps a
    /// name its pattern binds out of that element.
    Part(&'e [typed::Arm], usize, &'e Expr),
}

impl<'e> Waiting<'e> {
    /// The value it takes, if it keeps something now.
    fn kept(&self, out: &LocalSet) -> Option<&'e Expr> {
        let keeps = |p: &typed::Pattern| {
            let mut kept = false;
            p.each_bind(&mut |l| kept |= out.contains(&l));
            kept
        };
        match *self {
            Waiting::Let(pattern, value) => keeps(pattern).then_some(value),
            Waiting::Match(arms, scrutinee) => {
                arms.iter().any(|a| keeps(&a.pattern)).then_some(scrutinee)
            }
            Waiting::Part(arms, k, element) => arms
                .iter()
                .any(|a| match &a.pattern.kind {
                    PatKind::Tuple(ps) => ps.get(k).is_some_and(keeps),
                    _ => keeps(&a.pattern),
                })
                .then_some(element),
        }
    }
}

/// Every local this body consumes: stores in a construction, returns, captures,
/// or passes to a parameter that owns it.
fn collect_consuming<'e>(
    body: &'e Expr,
    own: &Own,
    counted: &mut dyn Counted,
    self_index: FuncIdx,
    out: &mut LocalSet,
    pieces: Option<&Dense<FuncIdx, bool>>,
    grew: &Grew<'_, 'e>,
) {
    crate::profile::work(crate::profile::Work::BodiesWalkedForConsumingUses, 1);
    // Each `let` and `match`, which takes its value once it keeps a binding.
    // That depends on what the rest of the body consumes, so they are asked
    // after the walk, again each time the set grows. Nothing else the walk
    // adds depends on the set, so the body is walked once.
    let mut waiting: Vec<Waiting<'e>> = Vec::new();
    // The addresses of the tuples a match takes apart, whose elements are
    // each taken as a `match` takes its value, natively.
    let mut scrutinees: Vec<usize> = Vec::new();
    let Grew { grown, bases } = *grew;
    // The tail of a function is returned, and a `let` transfers into a local
    // whose own last use decides the rest, so both count as consuming.
    //
    // So is handing on a **counted piece** of a local — `nl(ctx, acc.0)`,
    // `raw(ctx, o.inner, t)` — for the tail rule's reason below: the piece is
    // taken, so the whole is. Borrowed, the piece needs a count of its own
    // while the caller's count on the whole still holds it, so a list in it
    // is at two when the callee pushes and the push copies. Owned, the whole
    // is released as the piece is taken, and the list is at one.
    //
    // On JavaScript only a local the body reads every field of
    // ([`taken_apart`]), because there the count is a mark that never comes
    // off, and either answer leaves one somewhere. Borrowed, the piece is
    // marked: `draw(g)` answering `Gen { src: g.src, seed }` marked `src` on
    // every call, and every push onto it afterwards copied it. Owned, a
    // caller that keeps the local marks all of it: `cursor(lx)` takes one of
    // a lexer's eight fields, and marking the lexer marked its token list.
    // A body that reads every field rebuilds the local, so marking all of it
    // is what borrowing would have cost anyway.
    //
    // Natively, taking a growth takes what it grew: `f(ctx, acc.push(ctx, x))`
    // with `f` owning its list takes `acc`. Lent, `acc`'s lender still held
    // the block the push grew in place, so the list reached `f` at two and
    // `f`'s own push copied it, once per step of a fold whose step writes a
    // header and hands the list on. A field of a record an update is written
    // over is moved into the growth instead, as below. And taking a block, an
    // `if` or a `match` takes what it answers: the inliner turns
    // `add(ctx, add(ctx, acc))` into a `let` of a block whose tail is a push.
    // [`taken_apart`], worked out the first time a piece asks.
    let apart: std::cell::OnceCell<Vec<LocalId>> = std::cell::OnceCell::new();
    let consume_one = |e: &Expr, out: &mut LocalSet, counted: &mut dyn Counted| match &e.kind {
        // A name with no count holds nothing of anything, so keeping it
        // takes nothing either: `.Some(val)` out of a tree node is a
        // number, and taking the node for it made a descent own every
        // node it passed.
        ExprKind::Local(l) => {
            if counted.counted(&e.ty) != Answer::No {
                out.insert(*l);
            }
        }
        ExprKind::Field { .. } | ExprKind::TupleIndex { .. } => {
            if let Some(root) = field_root(e) {
                if counted.counted(&e.ty) == Answer::Yes
                    && (pieces.is_some()
                        || apart
                            .get_or_init(|| taken_apart(body, counted))
                            .binary_search(&root)
                            .is_ok())
                {
                    out.insert(root);
                }
            }
        }
        _ => {}
    };
    let consume = |e: &Expr, out: &mut LocalSet, counted: &mut dyn Counted| {
        all_tails(e, &mut |t| {
            let mut at = t;
            while let ExprKind::CallFunc { func, args } = &at.kind {
                match args.first() {
                    Some(r) if pieces.is_some_and(|g| grower(g, *func)) => at = r,
                    _ => break,
                }
            }
            let updated =
                !std::ptr::eq(at, t) && field_root(at).is_some_and(|r| bases.contains(&r));
            if !updated {
                consume_one(at, out, counted);
            }
            true
        });
    };
    typed::walk(body, &mut |e| match &e.kind {
        // Outermost first, so the match below has listed it.
        ExprKind::Tuple(_) if scrutinees.contains(&std::ptr::from_ref(e).addr()) => {}
        ExprKind::StructLit { fields: args, .. }
        | ExprKind::EnumLit { args, .. }
        | ExprKind::Tuple(args)
        | ExprKind::Array { elems: args, .. }
        | ExprKind::Closure { env: args, .. }
        | ExprKind::CallValue { args, .. } => {
            args.iter().for_each(|a| consume(a, out, counted));
        }
        ExprKind::CtxLit { bindings, .. } => {
            bindings.iter().for_each(|(_, a)| consume(a, out, counted))
        }
        ExprKind::StructUpdate { base, updates, .. } => {
            consume(base, out, counted);
            updates.iter().for_each(|(_, a)| consume(a, out, counted));
        }
        ExprKind::Lambda { captures, .. } => out.extend(captures.iter().copied()),
        // `let p = l;` gives `l` a second name, so consuming `p` consumes `l`.
        //
        // This is not an exotic shape: [`super::inline`] replaces a call with
        // a `let` per argument and the callee's body, so **every argument of
        // every inlined call arrives as one of these**. Without the rule, a
        // parameter whose only consuming use was a call that got inlined reads
        // as borrowed — `core/buri/ast`'s `ready(ctx, out)` is one `emit`
        // away from writing through the `Out` it was handed, the inliner
        // pastes `emit` in, and the parameter it pastes it over goes back to
        // borrowed. On the JavaScript branch that is a `$share` on the way in,
        // which makes the next push copy the whole list and the printer
        // quadratic (`language::sharing::growing_a_list_beside_another_field_is_linear`
        // is the same claim one shape smaller).
        //
        // A `let` that takes the value apart — `let (n, items) = acc;` — binds
        // pieces of it, and keeping a piece takes the whole, for the `Match`
        // rule's reason below. Borrowed instead, a step that handed `items` to
        // a function owning it gave that function a second count while the
        // caller's held the list, so its push copied (`ownership.rs`'s
        // `a_list_a_let_took_apart_and_handed_to_an_owning_function_grows_in_place`).
        ExprKind::Block { stmts, .. } => {
            for st in stmts {
                if let Stmt::Let { pattern, value, .. } = st {
                    waiting.push(Waiting::Let(pattern, value));
                }
            }
        }
        // Taking a value apart and keeping a piece takes the whole: the piece
        // is a reference into it, and it outlives the match. This is where a
        // uniquely-owned value becomes a dying one.
        //
        // Natively, a tuple the match is on is taken element by element: an
        // element no arm keeps a name of is only read ([`Scan::lent_tuple`]),
        // so `match ((a, b))` in a comparison leaves both parameters
        // borrowed. Taken whole, as a construction takes its parts, each
        // caller took a count of both to pass them, and the comparison
        // released both.
        ExprKind::Match { scrutinee, arms } => match &scrutinee.kind {
            ExprKind::Tuple(elems) if pieces.is_some() => {
                scrutinees.push(std::ptr::from_ref(&**scrutinee).addr());
                for (k, element) in elems.iter().enumerate() {
                    waiting.push(Waiting::Part(arms, k, element));
                }
            }
            _ => waiting.push(Waiting::Match(arms, scrutinee)),
        },
        // Natively, a value grown twice in a row — `items.push(ctx, a).push(ctx,
        // b)`, or the same through a `let` — is taken by the first growth. Lent,
        // the first push grew it in place and answered a second count on the
        // block the lender still held, so the second push found it at two and
        // copied it, once per step of a fold that pushes two elements. Not a
        // field of a record an update is written over: the update moves it
        // into the first growth instead (`Scan::children`), and taking the
        // record whole for it kept the update from moving the field at all.
        ExprKind::CallFunc { func, args } if pieces.is_some_and(|g| grower(g, *func)) => {
            let taken = match args.first().map(|r| &r.kind) {
                Some(ExprKind::Local(n)) => grown.iter().find(|(m, _)| m == n).map(|(_, r)| *r),
                Some(ExprKind::CallFunc { func, args })
                    if pieces.is_some_and(|g| grower(g, *func)) =>
                {
                    args.first()
                }
                _ => None,
            };
            let updated = taken
                .and_then(field_root)
                .is_some_and(|r| bases.contains(&r));
            if let Some(r) = taken.filter(|_| !updated) {
                consume(r, out, counted);
            }
            let row = own.get(*func);
            for (k, a) in args.iter().enumerate() {
                let owns = row.get(k).copied().unwrap_or(ir::Ownership::Own);
                if owns == ir::Ownership::Own {
                    consume(a, out, counted);
                }
            }
        }
        ExprKind::CallFunc { func, args } => {
            let row = own.get(*func);
            for (k, a) in args.iter().enumerate() {
                let owns = row.get(k).copied().unwrap_or(ir::Ownership::Own);
                if owns == ir::Ownership::Own {
                    consume(a, out, counted);
                }
            }
        }
        // A jump carries its arguments into the next iteration's parameters,
        // which outlive this one — so it takes them exactly as a call does.
        // `None` re-enters this function's own loop, so the row to read is its
        // own, which is what makes the fixpoint close over a loop.
        ExprKind::Continue { func, args, .. } => {
            let row = own.get(func.unwrap_or(self_index));
            for (k, a) in args.iter().enumerate() {
                let owns = row.get(k).copied().unwrap_or(ir::Ownership::Own);
                if owns == ir::Ownership::Own {
                    consume(a, out, counted);
                }
            }
        }
        _ => {}
    });
    // The returned value, through whatever tail position leads to it.
    all_tails(body, &mut |t| {
        // A tail that is a **projection of something counted** keeps a piece of
        // its root, and keeping a piece takes the whole for the `Match` arm's
        // reason one screen up: the piece outlives the call, so the value it
        // was read out of is this body's to account for. `nextLine(ctx, acc):
        // Out` answering `acc.0` is the shape, and answering it as a borrow is
        // what made the `Out` it hands back a second reference — marked, and
        // then copied by the next push into it.
        //
        // Counted, because a piece with no count is not a piece anybody holds:
        // `size(p: P): Int` answering `p.n` reads a number out and keeps
        // nothing, and taking `P` for it would cost every caller a count for a
        // field that is not one.
        let kept = match field_root(t) {
            Some(root) if counted.counted(&t.ty) == Answer::Yes => Some(root),
            _ => None,
        };
        match kept {
            Some(root) => {
                out.insert(root);
            }
            None => consume(t, out, counted),
        }
        true
    });
    // To a fixpoint. It terminates because the set only grows and is bounded
    // by the function's locals.
    loop {
        let before = out.len();
        waiting.retain(|w| match w.kept(out) {
            Some(value) => {
                consume(value, out, counted);
                false
            }
            None => true,
        });
        if out.len() == before {
            return;
        }
    }
}

/// Hands `f` every expression whose value the enclosing one returns
/// unchanged, left to right, until `f` answers `false`. Answers whether it
/// never did.
fn all_tails<'e>(e: &'e Expr, f: &mut impl FnMut(&'e Expr) -> bool) -> bool {
    match &e.kind {
        ExprKind::Block { tail: Some(t), .. } => all_tails(t, f),
        ExprKind::If { then, else_, .. } => all_tails(then, f) && all_tails(else_, f),
        ExprKind::Match { arms, .. } => arms.iter().all(|a| all_tails(&a.body, f)),
        // A loop is a whole function body, so what an entry answers is what
        // the function returns. Without this, a tail-recursive function's base
        // case did not count as returning its accumulator, and the parameter
        // carrying it was inferred borrowed.
        ExprKind::Loop { entries } => entries.iter().all(|x| all_tails(x, f)),
        _ => f(e),
    }
}

// ---------------------------------------------------------------------------
// Purity and abortability, the other two columns of `ir::Facts`
// ---------------------------------------------------------------------------

/// The intrinsics this compiler knows the effect of. Everything else is
/// `Effectful`, which is the answer that costs an attribute rather than
/// correctness.
///
/// The `derive*` family is here because `middle::derives` emits it and this
/// module is where its effect is written down: rendering and encoding allocate,
/// comparing and hashing do not.
fn intrinsic_purity(name: &str) -> ir::Purity {
    match name {
        "derivePrimHash" | "deriveArrayHash" | "deriveArrayEq" | "deriveArrayCompare" => {
            ir::Purity::Pure
        }
        "derivePrimShow" | "deriveArrayShow" | "derivePrimJson" | "deriveArrayJson" => {
            ir::Purity::Allocating
        }
        _ => ir::Purity::Effectful,
    }
}

/// Whether `program` reaches an intrinsic that [`crosses_tasks`]: the
/// whole-program [`Answers::crosses_tasks`].
pub fn reaches_a_crossing(program: &Program) -> bool {
    program
        .funcs
        .iter()
        .any(|f| matches!(&f.kind, FuncKind::Intrinsic(key) if crosses_tasks(key)))
}

/// Whether an intrinsic key **hands a value of this program to another
/// thread**: after the call, a block the caller made may be counted, read and
/// released by a thread that is not this one.
///
/// This is the seed of `Plan::crosses_tasks`, and it is the escape-analysis
/// question the multi-threaded mark asks (`middle::layout::CAP_SHARED_FLAG`).
/// Like `backend::js::park::suspends` it is a list of **keys** rather than of
/// effects, and for the sharper form of the same reason: `Tasks` is an effect
/// and `host_testing.TestTasks` is an implementation of it that runs every step
/// on the calling thread, so the answer is a property of the implementation the
/// program actually bound.
///
/// **By prefix, not method by method**, which is the direction an omission has
/// to cost performance rather than correctness. Every `host.HostTasks` row is
/// one today and every row track F adds — `sendMessage`, a detached `start` —
/// is one on the day it lands, without an edit here to remember. A key absent
/// from this list is a value the program is promised nobody else can see, and
/// the promise is kept by non-atomic counts on both backends, so an omission
/// here is a silent aliasing bug. `host.HostTasks` is spelled once and covers
/// the surface.
pub fn crosses_tasks(key: &str) -> bool {
    // `core/actor`, by prefix and for the sharper reason. A mailbox is a place
    // a value **waits** to be read, so a message posted here can be stepped by
    // any task that later drives the actor, and the state can be threaded by a
    // different one every time. That is exactly "a block the caller made may
    // be counted, read and released by a thread that is not this one", and it
    // is true of all ten keys — a `replyPut` on one thread and the
    // `replyTake` that reads it on another is the same hand-off as the queue's.
    // `core/tasks`'s scopes, by prefix and for the mailbox's reason exactly: a
    // spawned task **waits** in a scope until a round picks it up, and the
    // round that picks it up runs on a thread of its own on a native release
    // build. The closure and everything it captured are what cross.
    key.starts_with("actor.")
        || key.starts_with("host.HostTasks.")
        || key.starts_with("host_testing.ParallelTasks.")
        || key.starts_with("tasks.scope")
}

fn worse(a: ir::Purity, b: ir::Purity) -> ir::Purity {
    let rank = |p: ir::Purity| match p {
        ir::Purity::Pure => 0u8,
        ir::Purity::Allocating => 1,
        ir::Purity::Effectful => 2,
    };
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

/// Purity and abortability: two fixpoints over the same exact call graph,
/// computed in one iteration because they are the same walk.
///
/// The graph is the *post-monomorphization* one, so every column is per
/// instantiation.
///
/// Both columns only ever climb, so the answer is the same in any evaluation
/// order, and the order taken is the ownership fixpoint's: `order` is the
/// components of `deps` callees first. Every callee and every `Continue` target
/// a body reads is an edge of `deps`, so a component is reached with all its
/// inputs final — a non-recursive function is read once, and a recursive
/// component is read until it settles. Each body is walked once, by [`call_graph`].
fn infer_effects(
    program: &Program,
    deps: &Deps,
    effects: &Effects,
    order: &super::Components<FuncIdx>,
    fixed: &Fixed,
) -> (Dense<FuncIdx, ir::Purity>, Dense<FuncIdx, bool>) {
    let mut purity: Dense<FuncIdx, ir::Purity> = program.funcs.map(|f| match &f.kind {
        // A body that has not been built aborts when reached, and an
        // intrinsic is whatever the runtime does.
        FuncKind::Unbuilt | FuncKind::Dropped => ir::Purity::Pure,
        FuncKind::Intrinsic(key) => intrinsic_purity(key),
        FuncKind::Body(_) => ir::Purity::Pure,
    });
    let mut aborts: Dense<FuncIdx, bool> = program
        .funcs
        .map(|f| matches!(f.kind, FuncKind::Unbuilt | FuncKind::Intrinsic(_)));
    for (i, s) in fixed {
        *purity.get_mut(*i) = s.purity;
        *aborts.get_mut(*i) = s.can_abort;
    }
    for scc in order.iter() {
        if let Some(only) = settles_once(deps, scc) {
            effects_once(effects, only, &mut purity, &mut aborts);
            continue;
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &i in scc {
                changed |= effects_once(effects, i, &mut purity, &mut aborts);
            }
        }
    }
    (purity, aborts)
}

/// One function's purity and abortability: its body's own, against the rows
/// it calls. Returns whether either moved.
fn effects_once(
    effects: &Effects,
    i: FuncIdx,
    purity: &mut Dense<FuncIdx, ir::Purity>,
    aborts: &mut Dense<FuncIdx, bool>,
) -> bool {
    let Some(fx) = effects.get(i) else {
        return false;
    };
    let mut p = fx.purity;
    let mut a = fx.aborts;
    for c in &fx.calls {
        p = worse(p, *purity.get(*c));
        a |= *aborts.get(*c);
    }
    let (purity, aborts) = (purity.get_mut(i), aborts.get_mut(i));
    if *purity == p && *aborts == a {
        return false;
    }
    *purity = p;
    *aborts = a;
    true
}

// ---------------------------------------------------------------------------
// Node numbering
// ---------------------------------------------------------------------------

/// [`typed::children`], collected.
///
/// This and `typed::walk` have to agree, because [`NodeId`] is defined by the
/// latter and computed by the former; they are now the same arms, and
/// `preorder_matches_typed_walk` still says so. A `Vec` rather than the
/// callback because the numbering needs each child's *index* and needs to
/// stop early.
pub fn kids(e: &Expr) -> Kids<'_> {
    let mut out = Kids {
        len: 0,
        inline: [e; KIDS_INLINE],
        spill: Vec::new(),
    };
    typed::children(e, &mut |k| out.push(k));
    out
}

/// How many children [`Kids`] holds without allocating, which is more than
/// most nodes have.
const KIDS_INLINE: usize = 6;

/// A node's children, as [`kids`] collects them: in place up to
/// [`KIDS_INLINE`], since the scan asks at nearly every node, and in a `Vec`
/// past that.
pub struct Kids<'e> {
    len: usize,
    /// The first children; the rows past `len` are filler.
    inline: [&'e Expr; KIDS_INLINE],
    /// Every child, once there are more than fit in `inline`.
    spill: Vec<&'e Expr>,
}

impl<'e> Kids<'e> {
    fn push(&mut self, k: &'e Expr) {
        match self.inline.get_mut(self.len) {
            Some(slot) => *slot = k,
            None => {
                if self.spill.is_empty() {
                    self.spill.extend_from_slice(&self.inline);
                }
                self.spill.push(k);
            }
        }
        self.len = self.len.saturating_add(1);
    }
}

impl<'e> std::ops::Deref for Kids<'e> {
    type Target = [&'e Expr];

    fn deref(&self) -> &[&'e Expr] {
        if self.spill.is_empty() {
            self.inline.get(..self.len).unwrap_or_default()
        } else {
            &self.spill
        }
    }
}

impl<'e> IntoIterator for Kids<'e> {
    type Item = &'e Expr;
    type IntoIter = KidsIter<'e>;

    fn into_iter(self) -> KidsIter<'e> {
        KidsIter {
            kids: self,
            next: 0,
        }
    }
}

/// [`Kids`], by value.
pub struct KidsIter<'e> {
    kids: Kids<'e>,
    next: usize,
}

impl<'e> Iterator for KidsIter<'e> {
    type Item = &'e Expr;

    fn next(&mut self) -> Option<&'e Expr> {
        let k = self.kids.get(self.next).copied();
        self.next = self.next.saturating_add(1);
        k
    }
}

/// Walks a body handing each node its [`NodeId`]. This is the numbering
/// [`FuncPlan::sites`] is keyed by; `lower` uses this function rather than a
/// second copy of the rule.
pub fn preorder(body: &Expr, f: &mut impl FnMut(NodeId, &Expr)) {
    fn go(e: &Expr, next: &mut u32, f: &mut impl FnMut(NodeId, &Expr)) {
        let id = NodeId(*next);
        *next += 1;
        f(id, e);
        typed::children(e, &mut |k| go(k, next, f));
    }
    go(body, &mut 0, f);
}

/// The number of nodes in each subtree, in pre-order — so that a node's `k`th
/// child's id is computable from its own without a second traversal.
/// Every node's children, as one flat array with a start index per node.
///
/// The preorder array `subtree_sizes` builds says how big a subtree is, which
/// is enough to find the next sibling and not enough to find the `k`th child
/// without walking to it. This walks each node's children once — the total is
/// one entry per edge, so it is linear — and [`Scan::child`] is then a lookup.
fn child_index(sizes: &[u32], at: &mut Vec<u32>, ids: &mut Vec<u32>) {
    at.reserve(sizes.len().saturating_add(1));
    ids.reserve(sizes.len());
    for (i, size) in sizes.iter().enumerate() {
        at.push(u32::try_from(ids.len()).unwrap_or(u32::MAX));
        let node = u32::try_from(i).unwrap_or(u32::MAX);
        let end = node.saturating_add(*size);
        let mut cur = node.saturating_add(1);
        while cur < end {
            ids.push(cur);
            cur = cur.saturating_add(sizes.get(cur as usize).copied().unwrap_or(1));
        }
    }
    at.push(u32::try_from(ids.len()).unwrap_or(u32::MAX));
}

pub fn subtree_sizes(e: &Expr, out: &mut Vec<u32>) -> u32 {
    let mut sizes = Dense::new();
    let total = sizes_into(e, &mut sizes);
    out.extend(sizes.iter().copied());
    total
}

fn sizes_into(e: &Expr, out: &mut Dense<Pre, u32>) -> u32 {
    let me = out.push(0);
    let mut total = 1u32;
    typed::children(e, &mut |k| total += sizes_into(k, out));
    *out.get_mut(me) = total;
    total
}

// ---------------------------------------------------------------------------
// The insertion plan
// ---------------------------------------------------------------------------

/// Whether the value an expression produces is being taken (a count has to come
/// with it) or only read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Own,
    Borrow,
}

/// What is live at one point of the backwards scan.
///
/// One set, rewritten in place as the scan moves, rather than a fresh copy
/// answered at every node: a copy per node made a long expression over many
/// live names quadratic. A branch is scanned into the set and then taken back
/// out ([`Live::mark`], [`Live::undo`]), which is what lets two branches start
/// from the same set without either copying it.
///
/// Each entry it writes, reads in a walk or copies counts toward `rc live
/// entries touched` in `BURI_PROFILE`, which a copy per node makes `n²`.
#[derive(Default)]
struct Live {
    /// Each live local, with the tick it became live at and whether the
    /// function owned it then.
    at: HashMap<LocalId, (u64, bool)>,
    /// The owned ones among them, by the tick they became live at, so a
    /// branch can ask which owned locals became live after a point without
    /// reading the whole set.
    owned: BTreeMap<u64, LocalId>,
    tick: u64,
    /// Every change since the oldest open mark, to take back.
    log: Vec<Change>,
    open: usize,
}

#[derive(Clone, Copy)]
enum Change {
    Added(LocalId),
    Dropped(LocalId, u64, bool),
}

/// A point [`Live::undo`] takes the set back to.
#[derive(Clone, Copy)]
struct Mark {
    log: usize,
    tick: u64,
}

impl Clone for Live {
    fn clone(&self) -> Self {
        touched(self.len());
        Live {
            at: self.at.clone(),
            owned: self.owned.clone(),
            tick: self.tick,
            log: self.log.clone(),
            open: self.open,
        }
    }
}

/// Counts `n` entries of a [`Live`] touched.
fn touched(n: usize) {
    crate::profile::work(crate::profile::Work::RcLiveEntriesTouched, n);
}

impl Live {
    fn contains(&self, l: &LocalId) -> bool {
        self.at.contains_key(l)
    }

    fn len(&self) -> usize {
        self.at.len()
    }

    fn iter(&self) -> impl Iterator<Item = LocalId> + '_ {
        self.at.keys().inspect(|_| touched(1)).copied()
    }

    fn tick(&self) -> u64 {
        self.tick
    }

    /// Makes `l` live. `owned` is whether the function owns it. Only a name
    /// bound inside the construct being scanned changes that answer, and the
    /// scan takes such a name out of the set again before the construct ends.
    fn insert(&mut self, l: LocalId, owned: bool) {
        if self.at.contains_key(&l) {
            return;
        }
        touched(1);
        self.tick += 1;
        self.at.insert(l, (self.tick, owned));
        if owned {
            self.owned.insert(self.tick, l);
        }
        if self.open > 0 {
            self.log.push(Change::Added(l));
        }
    }

    fn remove(&mut self, l: &LocalId) {
        let Some((tick, owned)) = self.at.remove(l) else {
            return;
        };
        touched(1);
        if owned {
            self.owned.remove(&tick);
        }
        if self.open > 0 {
            self.log.push(Change::Dropped(*l, tick, owned));
        }
    }

    fn clear(&mut self) {
        let all: Vec<LocalId> = self.iter().collect();
        for l in all {
            self.remove(&l);
        }
    }

    fn mark(&mut self) -> Mark {
        self.open += 1;
        Mark {
            log: self.log.len(),
            tick: self.tick,
        }
    }

    /// Takes the set back to `mark`, and answers what had become live since
    /// that was still live.
    fn undo(&mut self, mark: Mark) -> HashSet<LocalId> {
        let changes = self.log.split_off(mark.log.min(self.log.len()));
        touched(changes.len());
        let mut added: HashSet<LocalId> = HashSet::default();
        for change in &changes {
            if let Change::Added(l) = change {
                if self.at.get(l).is_some_and(|(t, _)| *t > mark.tick) {
                    added.insert(*l);
                }
            }
        }
        for change in changes.into_iter().rev() {
            match change {
                Change::Added(l) => {
                    // Undone newest first, so what was added is still there.
                    let (tick, owned) = self
                        .at
                        .remove(&l)
                        .or_ice("an added local is live until undone");
                    if owned {
                        self.owned.remove(&tick);
                    }
                }
                Change::Dropped(l, tick, owned) => {
                    self.at.insert(l, (tick, owned));
                    if owned {
                        self.owned.insert(tick, l);
                    }
                }
            }
        }
        self.open = self.open.saturating_sub(1);
        if self.open == 0 {
            self.log.clear();
        }
        added
    }

    /// The owned locals that became live after `tick` and still are.
    fn owned_since(&self, tick: u64) -> impl Iterator<Item = LocalId> + '_ {
        self.owned
            .range(tick.saturating_add(1)..)
            .map(|(_, l)| *l)
            .inspect(|_| touched(1))
    }
}

/// A set of one function's locals, a flag for each: what [`Scan`] asks of
/// [`Scan::owned`], [`Scan::used`] and [`Scan::plain`] at nearly every node.
/// [`LocalSet::reset`] sizes it to the function's locals and keeps the room
/// it had. It answers in the locals' own order.
#[derive(Default, Clone)]
struct LocalSet {
    has: Dense<LocalId, bool>,
    len: usize,
}

impl LocalSet {
    /// Empties it, sized for `n` locals.
    fn reset(&mut self, n: usize) {
        self.has.refill(n, false);
        self.len = 0;
    }

    fn contains(&self, l: &LocalId) -> bool {
        *self.has.get(*l)
    }

    /// Adds `l`, and answers whether it was missing.
    fn insert(&mut self, l: LocalId) -> bool {
        let had = std::mem::replace(self.has.get_mut(l), true);
        self.len = self.len.saturating_add(usize::from(!had));
        !had
    }

    /// Takes `l` out, and answers whether it was there.
    fn remove(&mut self, l: &LocalId) -> bool {
        let had = std::mem::replace(self.has.get_mut(*l), false);
        self.len = self.len.saturating_sub(usize::from(had));
        had
    }

    fn len(&self) -> usize {
        self.len
    }

    fn capacity(&self) -> usize {
        self.has.capacity()
    }

    fn iter(&self) -> impl Iterator<Item = LocalId> + '_ {
        self.has.entries().filter(|(_, has)| **has).map(|(l, _)| l)
    }
}

impl Extend<LocalId> for LocalSet {
    fn extend<I: IntoIterator<Item = LocalId>>(&mut self, locals: I) {
        for l in locals {
            self.insert(l);
        }
    }
}

/// Counts a buffer the rc plan reuses from one function to the next that
/// had to grow for this one.
fn grown(grew: bool) {
    crate::profile::work(crate::profile::Work::RcBuffersGrown, usize::from(grew));
}

/// What one branch left live, for [`Scan::balance`].
enum Left {
    /// Scanned and taken back out: what it made live that was not live after
    /// the construct. Nothing that was live after it was taken away.
    Added(HashSet<LocalId>),
    /// The largest branch, scanned last and left in `live`.
    Kept,
}

/// What a construct's branches left live, for [`Scan::balance`].
enum Branches {
    /// Each branch's [`Left`].
    Split(Vec<Left>),
    /// Every branch scanned and taken back out, whole, because a jump under
    /// the construct may have taken away what was live after it.
    Whole(Vec<Whole>),
}

/// One branch of a construct under a jump, for [`Scan::balance_whole`].
struct Whole {
    /// What was live at its entry.
    live: HashSet<LocalId>,
}

struct Scan<'a> {
    func: &'a Func,
    counted: &'a mut dyn Counted,
    /// [`Scan::is_counted`]'s answer for each local, once asked.
    local_counted: Dense<LocalId, Option<bool>>,
    ownership: &'a Own,
    sizes: &'a [u32],
    /// Where node `i`'s children start in `child_ids`, by node id.
    child_at: Vec<u32>,
    /// Every node's children, in order, flattened. See [`child_index`].
    child_ids: Vec<u32>,
    /// Locals this function has an obligation to drop.
    owned: LocalSet,
    sites: Vec<Site>,
    unclassified: Vec<Ty>,
    /// Every local the body mentions at all, which is what decides whether a
    /// parameter is dropped where it arrives.
    used: LocalSet,
    /// Owned locals whose last use has been seen and whose drop has to land
    /// *after* the operation that read them. A borrow does not free anything,
    /// so the drop cannot go where the read is: `size(p)` has to keep `p`
    /// alive across the call and drop it after.
    pending: Vec<LocalId>,
    /// How far into [`Scan::pending`] the expression currently being scanned
    /// owns. Entries below it were raised by a sibling and belong to the parent
    /// that will flush after *every* sibling has run.
    ///
    /// The scan runs right to left, so an entry raised before this one started
    /// belongs to an expression that runs **later**. Without the mark,
    /// [`Scan::flush`] drained the whole list, and the first sibling to flush
    /// emitted a drop for a base its right-hand neighbour had not read yet —
    /// `p.a.reverse(ctx).concat(ctx, p.b)`, where the `reverse` call's own
    /// flush freed `p` between `p.a` and `p.b`.
    floor: usize,
    /// Where a drop goes when the code that would have run after this
    /// expression never does, because every path out of it is a jump: one key
    /// per `Continue` reached, each of them the last point before the back
    /// edge.
    jumps: Vec<(NodeId, Position)>,
    /// Whether every path out of the expression just scanned is a jump.
    diverged: bool,
    /// Where each local is named, by pre-order id, ascending, and the `let` or
    /// `match` that binds it, each with the lambda it is inside: [`Scan::names`].
    mentions: Mentions,
    binders: Dense<LocalId, Option<(u32, Option<u32>)>>,
    /// The function's own parameter ownership, for a `Continue` that re-enters
    /// the loop it is inside: the loop's variables *are* the parameters
    /// (`typed::ExprKind::Loop`).
    self_params: &'a [ir::Ownership],
    /// What the `let` being scanned binds, kept for the next one.
    binds: Vec<LocalId>,
    /// [`FuncPlan::inherits`], as it is found.
    inherits: Vec<(NodeId, Option<LocalId>)>,
    /// The right operand of a `&&` or `||` that is itself one, set as the
    /// scan steps into it. [`Scan::short_circuit`] reads it.
    chain_link: Option<NodeId>,
    /// How many `Continue`s come before each node in pre-order, and one past
    /// the end: [`Scan::jumps_within`].
    jumps_before: Vec<u32>,
    /// The fields of a dying base each functional update being scanned hands
    /// on whole — see [`handed_on_fields`]. Innermost last. `sharing` only.
    handed_on: Vec<(LocalId, Vec<FieldId>)>,
    /// Each field the body reads straight out of a local, as many times as
    /// it does, in order. `sharing` only.
    field_reads: Vec<(LocalId, FieldId)>,
    /// [`Scan::owned`] as the scan starts, which [`Scan::read_once`] asks of.
    sole_owned: LocalSet,
    /// The fields of a dying base each functional update being scanned may
    /// move out of it ([`moved_fields`]), with the update's node and the reads
    /// of those fields that lend them ([`lent_reads`]), which never move.
    /// Innermost last. Native only.
    moving: Vec<(LocalId, NodeId, Vec<FieldId>, Vec<*const Expr>)>,
    /// Dying update bases whose `?` escapes release them without the fields
    /// the update moved out, as a mask ([`Target::LocalExcept`]).
    escape_except: Vec<(LocalId, u64)>,
    /// [`FuncPlan::moved`], as it is found.
    moved: Vec<(NodeId, FieldId)>,
    /// [`FuncPlan::taken_apart`], as it fills.
    taken_apart: Vec<NodeId>,
    /// [`FuncPlan::unboxes`], as it fills.
    unboxes: Vec<NodeId>,
    /// [`FuncPlan::split`], as it fills.
    split: Vec<NodeId>,
    /// [`FuncPlan::parts_apart`], as it fills.
    parts_apart: Vec<(NodeId, u32, bool)>,
    /// Whether the last [`Scan::apart`] met a boxed field.
    boxed: bool,
    /// [`FuncPlan::inherited`], as it fills.
    inherited: Vec<LocalId>,
    /// The function's parameters and every local a `let` binds: the locals
    /// [`Scan::inline_read`] may read without using.
    plain: LocalSet,
    /// Every `?` node this body holds, in the order the scan reached them.
    ///
    /// The scan runs backwards and a `?` is an exit the tree does not spell,
    /// so a construct cannot know at the moment it defers a drop whether the
    /// subtree it is deferring past contains one. This is that question, asked
    /// the other way round: [`Scan::push`] looks the `?`s up by subtree when
    /// the drop is placed.
    tries: Vec<NodeId>,
    /// What each `?` has already been told to release, so that a target owed
    /// twice — by [`Scan::escape`] and again by a drop an ancestor defers —
    /// is released once.
    escaped: HashSet<(NodeId, Target)>,
    /// The roots [`Scan::match_`] is holding open across arms that jump,
    /// innermost last: [`Scan::drop_on_entry`] says why.
    held: Vec<LocalId>,
    opts: &'a Options,
    /// The functions whose answer is a piece of an argument, unmarked: under
    /// `sharing`, each instance of `list.get`. Empty natively.
    lent: &'a Dense<FuncIdx, bool>,
    /// [`Answers::lent`]: the functions whose answer is words of one of
    /// their arguments, and which argument.
    lends: &'a Dense<FuncIdx, Option<usize>>,
    /// The addresses of the values a lending function builds on its tails
    /// ([`lent_builds`]): each holds words of the argument it lends out of,
    /// so its parts are read rather than taken. Empty in any other function.
    lent_builds: Vec<usize>,
}

impl Scan<'_> {
    fn is_counted(&mut self, l: LocalId) -> bool {
        match *self.local_counted.get(l) {
            Some(counted) => counted,
            None => {
                let ty = self.func.locals.get(l).ty;
                // An unknown type is filed in `unclassified` the first time
                // it is met, which is all that list keeps of it.
                let counted = self.counted_ty(&ty);
                *self.local_counted.get_mut(l) = Some(counted);
                counted
            }
        }
    }

    fn counted_ty(&mut self, ty: &Ty) -> bool {
        match self.counted.counted(ty) {
            Answer::Yes => true,
            Answer::No => false,
            Answer::Unknown => {
                self.unclassified.push(*ty);
                false
            }
        }
    }

    fn push(&mut self, node: NodeId, at: Position, op: RcOp, target: Target) {
        self.sites.push(Site {
            node,
            at,
            op,
            target,
        });
        // A drop placed *after* a node runs on the path that falls out of that
        // node's bottom, and a `?` inside it has no such path: it returns. So
        // the same drop is owed on the failing path of every `?` this node
        // encloses, and this is the one place that can see both — the drop as
        // it is placed, and the `?`s the scan has already been through.
        if op == RcOp::DecRef && at == Position::After {
            self.owe_on_escape(node, target);
        }
    }

    /// Records `target` against every `?` **inside** `node`'s subtree.
    ///
    /// Subtree rather than "every `?` seen": a [`NodeId`] is a pre-order index
    /// and a subtree is the contiguous run `[node, node + size)`, so the test
    /// is two comparisons. Without it a drop placed after one statement would
    /// be owed by a `?` in the *next* statement, which the scan reached first
    /// because it runs backwards — and that drop has already run by then.
    fn owe_on_escape(&mut self, node: NodeId, target: Target) {
        let size = self.sizes.get(node.0 as usize).copied().unwrap_or(1);
        let end = node.0.saturating_add(size);
        let mut k = 0;
        while let Some(&t) = self.tries.get(k) {
            k += 1;
            if t.0 <= node.0 || t.0 >= end {
                continue;
            }
            // The `?`'s own operand is what the failing path reads its error
            // out of, so a temporary at or inside the `?` is the one thing on
            // that path that must survive it.
            if matches!(target, Target::Node(n) if n.0 >= t.0) {
                continue;
            }
            self.push_escape(t, target);
        }
    }

    /// Scans something and reports what jumped out of it: the keys of the
    /// `Continue`s inside, and whether *every* path out was one of them.
    ///
    /// A branch that ends in a jump has no "after", so a drop the enclosing
    /// expression wanted to put there has to go before the jump instead.
    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> (T, Vec<(NodeId, Position)>, bool) {
        let outer_jumps = std::mem::take(&mut self.jumps);
        let outer_diverged = std::mem::replace(&mut self.diverged, false);
        let out = f(self);
        let jumps = std::mem::replace(&mut self.jumps, outer_jumps);
        let diverged = std::mem::replace(&mut self.diverged, outer_diverged);
        self.jumps.extend(jumps.iter().copied());
        (out, jumps, diverged)
    }

    /// The drops raised inside the expression being scanned, taken off the
    /// list. Anything below [`Scan::floor`] stays: it belongs to a sibling that
    /// has not run yet.
    fn take_pending(&mut self) -> Vec<LocalId> {
        let floor = self.floor.min(self.pending.len());
        // Most constructs raise nothing, and `split_off` at the start of the
        // list would hand back a fresh buffer of the old one's capacity.
        if floor == self.pending.len() {
            return Vec::new();
        }
        let mut pending = self.pending.split_off(floor);
        pending.sort_by_key(|l| l.index());
        pending.dedup();
        pending
    }

    /// Emits the pending drops before each of a set of jumps, rather than
    /// after a node whose "after" is unreachable.
    fn flush_at(&mut self, keys: &[(NodeId, Position)]) {
        let pending = self.take_pending();
        for (node, at) in keys {
            for l in &pending {
                self.push(*node, *at, RcOp::DecRef, Target::Local(*l));
            }
        }
    }

    /// Emits the drops the children raised, after this node's own code. Every
    /// construct with children flushes; a branching one flushes per branch, so
    /// a drop cannot end up on a path that never made the value.
    fn flush(&mut self, node: NodeId) {
        let pending = self.take_pending();
        for l in pending {
            self.push(node, Position::After, RcOp::DecRef, Target::Local(l));
        }
    }

    /// What a **projection** does with the drops its base raised, which is not
    /// what every other construct does with them.
    ///
    /// `p.a`, `p.0`, `xs[i]` and `ctx.f` read their base without taking it, and
    /// the value they produce is *words copied out of the base* — a `Str`'s
    /// three words, a `[T]`'s two — with no count of their own. So the base has
    /// to outlive whatever goes on to read those words, and that is the
    /// **parent**, not the projection.
    ///
    /// Under [`Mode::Own`] the projection has just increfed what it produced,
    /// so the alias carries a count and the base may die here: this flushes,
    /// exactly as it always did.
    ///
    /// Under [`Mode::Borrow`] it must not. `"[${p.a}][${p.b}]"` is the shape
    /// and it was a wrong answer rather than a crash: the last mention of `p`
    /// is `p.b`, so flushing here dropped the pair — and with it the two string
    /// blocks its fields named — *before* the `str.concat` chain that reads
    /// them ran, and `malloc` handed the freed block straight back to the next
    /// concatenation. `match (xs[i]) { .. }` is the same bug one construct
    /// over, and there it was a segmentation fault. Leaving the drop pending
    /// hands it to the enclosing construct, which flushes after its own code:
    /// [`Scan::children`] after every sibling has been read, [`Scan::match_`]
    /// after the arms.
    ///
    /// This is the same deferral, for the same reason, that
    /// [`Scan::children`]'s doc comment describes for a bare `Local` handed to
    /// a borrowing construct. A projection of one is no less an alias than the
    /// local itself, and it took three shapes to notice.
    fn project(&mut self, id: NodeId, mode: Mode) {
        if mode == Mode::Own {
            self.flush(id);
        }
    }

    /// The count a projection takes, and the temporary it takes it out of.
    ///
    /// Two cases, and only the second is new.
    ///
    /// * A base this function can still **name** — a local, or a projection
    ///   chain down to one — is dropped by whoever owns that name, and
    ///   [`Scan::project`] is what decides when. The projection's own value is
    ///   an alias, so it needs a count only where the parent takes it.
    ///
    /// * A base that is **fresh** has no name and no owner: it is a value this
    ///   expression built, holding counts it took on its way out of whatever
    ///   built it, and the words this projection copies out of it are the only
    ///   part of it anyone goes on to read. Nothing else can reach it, so it is
    ///   released *here* — after the field it hands on has been increfed, so
    ///   the count never touches zero in between. What the projection then
    ///   holds is an owned reference with no name, which is what a temporary
    ///   is, and [`fresh`] says so: a borrowing parent drops it through
    ///   [`Scan::drop_temporary`] and an owning one takes it, exactly as for
    ///   any other temporary.
    ///
    /// Without the release, **`crypto.sha256Text(ctx, "x").0` leaked the
    /// digest's `[U8]` block.** A struct is a stack value in both backends
    /// (this module's header, on cell reuse), so there was nothing to free the
    /// aggregate; its one counted field was handed on carrying the count the
    /// call had taken for it, and no site anywhere named the temporary the
    /// field came out of. It is `crypto/sha256.buri`'s five live blocks, and
    /// `a_projection_of_a_temporary_releases_it` is the plan.
    ///
    /// **Not a premature free.** The release only ever fires on a base
    /// [`fresh`] answers for — a construction or a call result, never a
    /// [`ExprKind::Local`] or an alias of one — so no name is left pointing at
    /// what it frees, and the one field that outlives it was increfed on the
    /// line above.
    /// Scans a scope that runs later and elsewhere — a lambda's body, under
    /// [`Options::sharing`]. The marks it finds belong to this function's
    /// plan; its liveness and its pending releases do not touch the outer
    /// scan's, which is why all four cursors are swapped out around it.
    ///
    /// An empty liveness is the honest start: nothing in the enclosing
    /// function runs after the lambda's body, because the body does not run
    /// where it is written.
    fn nested(&mut self, body: &Expr, id: NodeId) {
        let pending = std::mem::take(&mut self.pending);
        let jumps = std::mem::take(&mut self.jumps);
        let floor = std::mem::replace(&mut self.floor, 0);
        let diverged = std::mem::replace(&mut self.diverged, false);
        self.expr(body, id, &mut Live::default(), Mode::Own);
        self.pending = pending;
        self.jumps = jumps;
        self.floor = floor;
        self.diverged = diverged;
    }

    /// Narrows [`Scan::owned`] to what a lambda's body owns, and answers the
    /// set it replaced so the caller can put it back.
    ///
    /// **A capture is not the closure's to spend.** `owned` is the set of
    /// locals this *function* has an obligation to drop, and every rule that
    /// reads it — a last read taking the count instead of a new one, a
    /// `match` consuming its scrutinee, a functional update writing through
    /// its base — is asking "is this the last reader of a value nobody else
    /// holds". Inside a lambda's body that question has a different answer,
    /// because the body runs later, elsewhere, and **more than once**: the
    /// enclosing scope's liveness says nothing about whether the closure will
    /// be called again, so a capture always has a second reader.
    ///
    /// Scanning the body against the outer `owned` said otherwise, and the
    /// JavaScript backend read the missing increment as a missing `$share` —
    /// so `xs.slice(c, 0, i)` on a captured list took the runtime's
    /// unique-owner path and truncated the list **in place**, and every later
    /// call in the same `mapCtx` sliced what was left. `list.range(ctx, 0, 3)
    /// .mapCtx(ctx, fn(c, i) => xs.slice(c, 0, i).len())` answered `0, 0, 0`.
    /// The native branch never had it: `middle::closures` lifts the body into
    /// a function with a plan of its own, and a capture reaches it as a field
    /// of the environment rather than as a local this scan owns.
    ///
    /// What is left owned is exactly what [`analyze`] seeds — a `let`'s
    /// bindings and a lambda's parameters — restricted to this body, so an
    /// accumulator threaded through `foldCtx` still writes through. A `match`
    /// arm's payload is not seeded by either, here or there: [`Scan::match_`]
    /// adds one as it goes, into whichever set is current, which is this one.
    fn enter_lambda(&mut self, params: &[LocalId], body: &Expr) -> LocalSet {
        let mut inside: HashSet<LocalId> = params.iter().copied().collect();
        typed::walk(body, &mut |e| match &e.kind {
            ExprKind::Block { stmts, .. } => {
                for st in stmts {
                    if let Stmt::Let { pattern, .. } = st {
                        let mut bound: Vec<LocalId> = Vec::new();
                        pattern.binds(&mut bound);
                        inside.extend(bound);
                    }
                }
            }
            ExprKind::Lambda { params, .. } => inside.extend(params.iter().copied()),
            _ => {}
        });
        let mut kept = LocalSet::default();
        kept.reset(self.func.locals.len());
        kept.extend(self.owned.iter().filter(|l| inside.contains(l)));
        std::mem::replace(&mut self.owned, kept)
    }

    /// Whether a projection's base is a **tail-shaped** value this expression
    /// has to own rather than borrow.
    ///
    /// `compound` is a `Block`, an `If` or a `Match`: a value that arrives
    /// through a tail, and whose tail may be an alias of a local the construct
    /// itself owns. Borrowing such a base means the construct drops that local
    /// on its way out — before the projection has read the words it is copying
    /// out of it. [`Scan::children`] promotes a compound child to [`Mode::Own`]
    /// for exactly this reason and says so at length; a projection is a
    /// construct with a child too, and it was the one place the promotion was
    /// missing.
    ///
    /// `middle::inline` is what makes this common rather than exotic: it
    /// replaces a call with the callee's **body**, and a body is a `Block`. So
    /// `identity(outer(ctx)).inner` — a projection off a generic call — becomes
    /// a projection off a block whose tail is the block's own `let`, and the
    /// block released it between the call and the field read. That is issue
    /// #33, and `lower.rs`'s
    /// `a_projection_never_reads_a_base_this_block_has_already_released` is
    /// what the emitted instructions have to say about it.
    ///
    /// **Owning the base is half of the answer.** [`Scan::projected`] then
    /// increfs the field and releases the base, so the projection is holding
    /// an owned reference with no name — and [`fresh`] is what tells the
    /// enclosing construct to drop it. The two have to agree about the same
    /// bases or the count goes out and does not come back; [`fresh_leaf`]
    /// asks `compound` for that reason.
    fn tail_shaped_base(&mut self, base: &Expr) -> bool {
        compound(base) && self.counted_ty(&base.ty.clone())
    }

    fn projected(
        &mut self,
        e: &Expr,
        base: &Expr,
        id: NodeId,
        bid: NodeId,
        mode: Mode,
        base_dead: bool,
    ) {
        // Asked again rather than passed in: it is a question about the base's
        // shape, the answer is the same both times, and a caller that could
        // pass a different one is a way for the mode and the count to disagree.
        let takes = self.tail_shaped_base(base) || fresh(base, self.lends);
        // A projection out of a newly-allocated literal container (`StructLit`,
        // `Tuple`, `EnumLit`, etc.) is never shared by the container itself
        // (any shared fields were already marked when placed inside it).
        //
        // Any *other* temporary base — such as a function call
        // (`node.log.members().voters`), `if`, `match`, block, or `?` — may
        // return a value that is already marked `$shared`, so we cannot drop
        // the mark statically; instead we propagate sharing from the base
        // (`inherits` with `None` -> `$pieceOf(base, index)`), which marks the
        // field iff the base is `$shared` and leaves fresh unshared temporaries
        // like `types.foldCtx(...).0` unmarked with zero copies.
        //
        // `sharing` only. On the native branch the increment is a count
        // somebody has to give back, and [`fresh`] is one half of the pair
        // that says who; [`Scan::drop_temporary`] is the other.
        let nameless = self.opts.sharing && unshared_alloc(base);
        // A field a native functional update moves out of its dying base takes
        // the base's count for it rather than a new one ([`Scan::moves_out`]).
        let moved = mode == Mode::Own && !takes && self.moves_out(e, base);
        if (mode == Mode::Own || takes) && self.counted_ty(&e.ty.clone()) && !nameless && !moved {
            self.push(id, Position::After, RcOp::IncRef, Target::Node(id));
            // Perceus's drop specialisation, with the answer deferred: a field
            // read out of a dying owned parent or a fresh temporary is a second
            // reference only if that parent (or an intermediate holder on the
            // projection chain) was marked `$shared`. A `lent` call
            // (`list.at`/`list.get`) returns an unmarked element of a
            // potentially live/shared list, so projections out of one must be
            // marked unconditionally.
            if self.opts.sharing && !self.lent_rooted(base) {
                if let Some(root) = borrowed_root(base, self.lends) {
                    if self.owned.contains(&root) && (base_dead || self.hands_on(e, base)) {
                        self.inherits.push((id, Some(root)));
                    }
                } else if fresh(base, self.lends) {
                    self.inherits.push((id, None));
                }
            }
        }
        if takes && self.counted_ty(&base.ty.clone()) {
            self.push(id, Position::After, RcOp::DecRef, Target::Node(bid));
        }
        self.project(id, mode);
    }

    /// Whether `e` reads a field straight out of a local `root` that the
    /// functional update being scanned hands on whole ([`handed_on_fields`]),
    /// so that `root` being live — read again by the update's *other* fields —
    /// is no second reference to what this field holds.
    fn hands_on(&self, e: &Expr, base: &Expr) -> bool {
        let (ExprKind::Field { index, .. }, ExprKind::Local(root)) = (&e.kind, &base.kind) else {
            return false;
        };
        match self.handed_on.iter().rev().find(|(r, _)| r == root) {
            Some((_, fields)) => fields.contains(index),
            None => self.read_once(*root, Some(*index)),
        }
    }

    /// Whether `root` is a local this function owned from the start that the
    /// body only ever reads field by field, and reads field `index` of once —
    /// any field, for `None`.
    ///
    /// [`rebuilt_from`]'s question asked of a whole body. A local nothing reads
    /// whole and nothing captures is held by no one else, so the one read of a
    /// field is the last reference to what the field holds, however much of
    /// the rest of the local is still to be read. `search`, taking the queue
    /// out of its `Search { dist, queue }` and reading `dist` afterwards,
    /// popped the queue in place only this way: marked, every pop copied the
    /// whole heap.
    ///
    /// A read is counted once wherever it sits. That is once per binding: a
    /// `let` binds again each time its block runs, and a loop is always a
    /// whole body whose back edge binds every parameter again.
    fn read_once(&self, root: LocalId, index: Option<FieldId>) -> bool {
        // Only `sharing` fills [`Scan::field_reads`], and [`Scan::sole_owned`].
        let reads = &self.field_reads;
        let from = reads.partition_point(|(r, _)| *r < root);
        let to = reads.partition_point(|(r, _)| *r <= root);
        let of_root = reads.get(from..to).unwrap_or_default();
        // Every other place the body names it reads it whole.
        if self.mentions.of(root, 0).count() != of_root.len() || !self.sole_owned.contains(&root) {
            return false;
        }
        of_root
            .chunk_by(|a, b| a == b)
            .any(|run| matches!(run, [(_, f)] if index.is_none_or(|i| i == *f)))
    }

    /// Whether `e` is the one read of a field the innermost native update over
    /// `base` moves out of it ([`moved_fields`]), and records the move if so.
    ///
    /// The count the read takes is the one the dying base held for the field,
    /// so no increment is placed, and [`FuncPlan::moved`] tells `lower` not to
    /// release the field's old value after the update either: whoever took it
    /// releases it now. A function the field is handed to, and a push inside
    /// it, then finds the list at `rc == 1`.
    fn moves_out(&mut self, e: &Expr, base: &Expr) -> bool {
        let Some((update, index)) = self.movable(e, base) else {
            return false;
        };
        self.moved.push((update, index));
        true
    }

    /// The struct local and field mask an owning read `e` of `base.f` moves
    /// `f` out of, on the native branch: `base` is a counted local this
    /// function owns and nothing after the read uses.
    fn moved_from_dying(
        &mut self,
        e: &Expr,
        base: &Expr,
        live: &Live,
        mode: Mode,
    ) -> Option<(LocalId, u64)> {
        let (ExprKind::Field { index, .. }, ExprKind::Local(root)) = (&e.kind, &base.kind) else {
            return None;
        };
        let moves = mode == Mode::Own
            && !self.opts.sharing
            && index.index() < 64
            && self.owned.contains(root)
            && !live.contains(root)
            && self.counted_ty(&e.ty.clone());
        moves.then(|| (*root, 1u64 << index.index()))
    }

    /// The update and field index [`Scan::moves_out`] would record for `e`.
    fn movable(&mut self, e: &Expr, base: &Expr) -> Option<(NodeId, FieldId)> {
        let (ExprKind::Field { index, .. }, ExprKind::Local(l)) = (&e.kind, &base.kind) else {
            return None;
        };
        let update = self.moving.iter().rev().find(|(r, ..)| r == l).and_then(
            |(_, update, fields, lent)| {
                (fields.contains(index) && !lent.contains(&std::ptr::from_ref(e)))
                    .then_some(*update)
            },
        )?;
        self.counted_ty(&e.ty.clone()).then_some((update, *index))
    }

    /// The base of a functional update that this update is the last use of: a
    /// counted local this function owns and nothing after the update reads.
    /// The native question; `sharing` has [`dies_here`].
    fn dying_base(&mut self, base: &Expr, live: &Live) -> Option<LocalId> {
        let ExprKind::Local(root) = &base.kind else {
            return None;
        };
        (self.owned.contains(root) && !live.contains(root) && self.is_counted(*root))
            .then_some(*root)
    }

    /// A functional update whose base dies in it, on the native branch: the
    /// update **takes the base's own count** and lends the base to its
    /// replacements, rather than taking a second count and leaving the first
    /// to a drop after it.
    ///
    /// The generic scan ([`Scan::children`]) reads the base first, in
    /// evaluation order, and the replacements' reads of it after. So
    /// `Out { ..out, pieces: out.pieces.push(ctx, t) }` saw `out` still live
    /// past the base, took a second count for `..out` — a retain of every
    /// counted field, `pieces` included — and dropped `out` after the update.
    /// The push then ran with the list's count at two, failed the `rc == 1`
    /// test, and copied the whole list: a loop over this shape was quadratic,
    /// and it is how `core/buri/ast` writes every piece it prints and every
    /// token it lexes.
    ///
    /// Here the replacements are scanned as though `root` outlived them, so no
    /// read inside them is its last use and none raises a drop; then the base
    /// is scanned against what is live after the update, where it is the last
    /// use, and takes `root`'s count with no increment. Nothing else changes:
    ///
    ///  * **The base outlives every replacement.** `lower`'s
    ///    [`ExprKind::StructUpdate`] holds it from `..base` to the struct it
    ///    builds: the fields it keeps go into that struct with the count the
    ///    base gave them, and the fields it replaces are released after it. So a
    ///    replacement that *borrows* `root.f` — a push's receiver, a length —
    ///    reads a field nothing releases before it has finished.
    ///  * **A replacement that takes a count still takes one**, with one
    ///    exception. `root` is live inside the replacements, so an owning read
    ///    of `root`, a closure that captures `root`, and an owning read of a
    ///    field the update keeps each increment exactly as they did. Only the
    ///    duplicate `..base` count is gone, which is why a field shared with
    ///    anything else — a second field, another record, a capture — still
    ///    fails the `rc == 1` test at run time and copies.
    ///  * **The exception is a move.** An owning read of a field the update
    ///    replaces, read once and on every path ([`moved_fields`]), takes the
    ///    base's count for that field instead of a new one, and `lower` skips
    ///    the release of its old value ([`FuncPlan::moved`]). That is
    ///    `Outer { ..o, inner: raw(ctx, o.inner, t) }`: the field is handed on
    ///    with the count it had, so the update inside `raw` finds its own base
    ///    dying too. A nested update written in place,
    ///    `Out { ..o.inner, pieces: o.inner.pieces.push(…) }`, reads `inner`
    ///    twice, so it is not a move: it takes a count and the push copies.
    ///  * **A `?` inside a replacement releases the base.** `root` is in the
    ///    live set it escapes from, so [`Scan::escape`] drops it, which is the
    ///    count the update was holding. (The generic scan took a second count
    ///    for `..base` there, and the escape released only the first: a block
    ///    leaked per failing `?`.)
    ///
    /// A base something reads after the update is not dying, and keeps the
    /// generic scan: the update then holds a count of its own and the push
    /// copies, which is what leaves the old value unchanged.
    fn update_dying(
        &mut self,
        root: LocalId,
        base: &Expr,
        updates: &[(FieldId, Expr)],
        id: NodeId,
        live: &mut Live,
    ) {
        self.enliven(live, root);
        let (moved, lent) = moved_fields(root, updates, self.lends);
        let mask = moved.iter().fold(0u64, |m, f| m | (1u64 << f.index()));
        self.moving.push((root, id, moved, lent));
        self.escape_except.push((root, mask));
        let first = self.sites.len();
        for (k, (_, value)) in updates.iter().enumerate().rev() {
            let kid = self.child(id, k + 1);
            self.expr(value, kid, live, Mode::Own);
            self.held_until_taken(id, value, kid);
        }
        self.escape_except.pop();
        self.moving.pop();
        // A field the update could move is moved only by an owning read, and
        // which reads own is known once they are scanned — after the `?`s
        // that follow them, since the scan runs backwards. So the escapes
        // keep back exactly what was moved.
        let taken = self
            .moved
            .iter()
            .filter(|(u, _)| *u == id)
            .fold(0u64, |m, (_, f)| m | (1u64 << f.index()));
        for site in self.sites.iter_mut().skip(first) {
            if site.target == Target::LocalExcept(root, mask) {
                site.target = if taken == 0 {
                    Target::Local(root)
                } else {
                    Target::LocalExcept(root, taken)
                };
            }
        }
        live.remove(&root);
        let bid = self.child(id, 0);
        self.expr(base, bid, live, Mode::Own);
        self.flush(id);
    }

    /// Whether `e` reads a value with no count out of a local through fields
    /// and tuple positions alone, on the native branch — a read that is no use
    /// of the local at all.
    ///
    /// A struct and a tuple are register or stack values in both backends (this
    /// module's header, on cell reuse), so `out.at` is a word of `out`'s own value
    /// and not a load through any block. Releasing `out` releases the blocks
    /// its counted fields name, and leaves `at` where it was. So the read needs
    /// neither a count nor `out` to be alive, and treating it as a use is what
    /// kept `out` live past an update or a call that could have taken it:
    /// `let started = ready(ctx, out); … anchor(ctx, written, started.at, …)` is
    /// how `core/buri/ast` prints every statement, pattern and expression, and
    /// `started` read later made every one of them hand `emit` a second
    /// reference — so the first push of each copied the whole list.
    ///
    /// Not a use means not in the live set, no drop placed after it, and not in
    /// [`Scan::used`], so a local whose only reads are these is released where
    /// it arrives or where it is bound, exactly as one nothing reads. Hence the
    /// three conditions:
    ///
    ///  * **The value is answered `No`**, not `Unknown`: a type the classifier
    ///    cannot answer may hold a reference, and that read would then outlive
    ///    the block it names.
    ///  * **The path is fields and tuple positions only** ([`field_root`]). An
    ///    `Index` loads through a list's block, and `CtxGet` through a context.
    ///  * **The local is a parameter or a `let` binding.** Those are the locals
    ///    whose release does not depend on being read: one nothing reads is
    ///    dropped on entry or where it is bound. A `match` arm's payload is
    ///    handled by [`Scan::match_`] from its liveness, and is left alone.
    ///
    /// `sharing` asks [`Scan::no_reference_path`] instead.
    fn inline_read(&mut self, e: &Expr) -> bool {
        if self.opts.sharing || self.counted.counted(&e.ty) != Answer::No {
            return false;
        }
        if !matches!(e.kind, ExprKind::Field { .. } | ExprKind::TupleIndex { .. }) {
            return false;
        }
        // A field `middle::layout` boxed is a load through a block, which the
        // owner's release frees: `mid.kids.length()` read a freed box when the
        // `decref` of `mid` went first.
        if self.through_box(e) {
            return false;
        }
        field_root(e).is_some_and(|root| self.plain.contains(&root))
    }

    /// Whether a path of fields and tuple positions passes through a boxed
    /// field anywhere along it.
    fn through_box(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Field { base, .. } => {
                self.counted.boxes(&base.ty, &e.ty) || self.through_box(base)
            }
            ExprKind::TupleIndex { base, .. } => self.through_box(base),
            _ => false,
        }
    }

    /// The local a projection may be scanned **without** keeping alive, because
    /// what it reads out is not a reference to anything.
    ///
    /// This is the sharing question taken literally. [`sharing`] asks *where
    /// does a second reference to a value come into existence*, and its live
    /// set is the answer's input: a local is live where a later read of it
    /// would be that second reference. Reading `out.at` out of a
    /// `struct Out { pieces: [Str], at: Int }` is not one. The field is an
    /// `Int`, its type cannot reach a list — which is exactly what
    /// [`Counted`] answers under [`Leaves::Lists`], with an unanswerable type
    /// counted rather than skipped — so nothing that could later be written
    /// through is named by it.
    ///
    /// Without this, **the field's position in the struct decides whether a
    /// push writes in place.** `Out { ..out, pieces: out.pieces.push(ctx, s),
    /// at: out.at + n }` is scanned backwards, so `out.at` is read first and
    /// puts `out` in the live set, and the projection under the push then sees
    /// a base something still reads — the one thing that stops
    /// [`Scan::projected`] letting a field inherit its parent's mark. So the
    /// push copies, growing a list in a loop becomes quadratic, and moving the
    /// same two fields' declarations past each other makes it linear again.
    /// `core/buri/ast`'s printer is the shape that found it: five milliseconds
    /// against fifteen hundred on the same data.
    ///
    /// Three conditions, and all three are what makes it sound:
    ///
    ///  * **`sharing` only.** The native branch's live set answers a different
    ///    question — where a *release* goes — and a value still has to be
    ///    released after its last uncounted field is read.
    ///  * **The projection's type is uncounted**, so it holds no list, and no
    ///    in-place write anywhere can change what it reads. A struct or a
    ///    tuple is an array the JavaScript backend never writes through; only
    ///    a list is, and a list is what "uncounted" rules out.
    ///  * **The base is a plain path of locals and fields.** An `Index` reads
    ///    its subscript and a call reads its arguments, and those are reads of
    ///    other locals that this must not drop.
    ///
    /// A root already live stays live: the question is only whether *this*
    /// read is what keeps it so.
    fn no_reference_path(&mut self, e: &Expr) -> Option<LocalId> {
        if !self.opts.sharing || self.counted_ty(&e.ty.clone()) {
            return None;
        }
        field_root(e)
    }

    /// The id of the `k`th child of the node at `id`, from the subtree sizes —
    /// the same preorder numbering `walk` assigns, so a site recorded here and
    /// a site read there name the same node.
    ///
    /// A lookup, not a walk. A preorder array records a subtree's size and not
    /// where its siblings start, so finding the `k`th child by walking is
    /// `O(k)` — and every caller asks for `k = 0, 1, 2, …` in turn, which makes
    /// the pass quadratic in the width of the widest node. A `match` is as wide
    /// as its enum: `wide-match/20k` is one 10,000-arm match and that was 50 M
    /// steps of the walk. [`child_index`] pays for all of them once.
    fn child(&self, id: NodeId, k: usize) -> NodeId {
        let first = self
            .child_at
            .get(id.0 as usize)
            .copied()
            .or_ice("every node has a row") as usize;
        NodeId(
            *self
                .child_ids
                .get(first + k)
                .or_ice("every caller asks for a child the node has"),
        )
    }

    /// Makes `l` live, noting whether this function owns it.
    fn enliven(&self, live: &mut Live, l: LocalId) {
        live.insert(l, self.owned.contains(&l));
    }

    fn size(&self, id: NodeId) -> u32 {
        self.sizes.get(id.0 as usize).copied().unwrap_or(1)
    }

    /// Whether a `Continue` is anywhere under `id`.
    fn jumps_within(&self, id: NodeId) -> bool {
        let start = id.0 as usize;
        let end = start.saturating_add(self.size(id) as usize);
        let at = |k: usize| self.jumps_before.get(k).copied().unwrap_or(0);
        at(end) > at(start)
    }

    /// Scans the branches of an `if` or a `match`, each from what is
    /// live after the construct, which is `live` on the way in. `rows` hold
    /// each branch's subtree size beside what `scan` needs to scan it.
    ///
    /// The largest branch is scanned last and left in `live`. Every other one
    /// is scanned and taken back out, keeping only what it added, so a long
    /// chain of branches pays for its short ones and not for the live set it
    /// carries past them. That leans on a branch never taking away what was
    /// live after it, and only a `Continue` does: under one, every branch is
    /// kept whole, in order. A jump is in tail position, where little is live.
    fn branches<R>(
        &mut self,
        id: NodeId,
        live: &mut Live,
        rows: &mut [(u32, R)],
        scan: &mut dyn FnMut(&mut Self, &mut R, &mut Live),
    ) -> Branches {
        if self.jumps_within(id) {
            let mut wholes = Vec::with_capacity(rows.len());
            for (_, row) in rows.iter_mut() {
                let mark = live.mark();
                let outer = std::mem::replace(&mut self.diverged, true);
                scan(self, row, live);
                self.diverged = outer && self.diverged;
                wholes.push(Whole {
                    live: live.iter().collect(),
                });
                live.undo(mark);
            }
            return Branches::Whole(wholes);
        }
        let last = rows
            .iter()
            .enumerate()
            .max_by_key(|(_, (size, _))| *size)
            .map(|(i, _)| i);
        let mut left: Vec<Left> = rows.iter().map(|_| Left::Kept).collect();
        let (others, kept): (Vec<_>, Vec<_>) = left
            .iter_mut()
            .zip(rows.iter_mut())
            .enumerate()
            .partition(|(i, _)| Some(*i) != last);
        for (_, (slot, (_, row))) in others {
            let mark = live.mark();
            scan(self, row, live);
            *slot = Left::Added(live.undo(mark));
        }
        for (_, (_, (_, row))) in kept {
            scan(self, row, live);
        }
        Branches::Split(left)
    }

    /// Drops, at the entry of a branch, every owned local the branch does not
    /// use but a sibling does. This is what makes the counts agree at a join
    /// without a merge block to put anything in.
    ///
    /// `left` is what [`Scan::branches`] answered, `tick` the set's tick before
    /// it ran, and `ids` where each branch's drops go. The union of the
    /// branches is left in `live`, less `tokens`: consumed scrutinees, which
    /// are out of the balancing question.
    fn balance(
        &mut self,
        live: &mut Live,
        tick: u64,
        ids: &[NodeId],
        left: Branches,
        tokens: &[LocalId],
    ) {
        let left = match left {
            Branches::Whole(wholes) => {
                self.balance_whole(live, ids, &wholes, tokens);
                return;
            }
            Branches::Split(left) => left,
        };
        // What the kept branch lacks is what the others added, read before
        // they are added to it.
        let mut kept_extra: Vec<LocalId> = Vec::new();
        for l in &left {
            if let Left::Added(added) = l {
                kept_extra.extend(added.iter().copied().filter(|x| {
                    !tokens.contains(x) && !live.contains(x) && self.owned.contains(x)
                }));
            }
        }
        kept_extra.sort_by_key(|l| l.index());
        kept_extra.dedup();
        for l in &left {
            if let Left::Added(added) = l {
                for x in added {
                    self.enliven(live, *x);
                }
            }
        }
        for t in tokens {
            live.remove(t);
        }
        // What any other branch lacks is an owned local some branch made live
        // and it did not.
        for (bid, l) in ids.iter().zip(&left) {
            let extra = match l {
                Left::Added(added) => {
                    let mut extra: Vec<LocalId> = live
                        .owned_since(tick)
                        .filter(|x| !added.contains(x) && self.owned.contains(x))
                        .collect();
                    extra.sort_by_key(|l| l.index());
                    extra
                }
                _ => std::mem::take(&mut kept_extra),
            };
            self.drop_on_entry(*bid, extra);
        }
    }

    /// [`Scan::balance`] over branches kept whole.
    fn balance_whole(
        &mut self,
        live: &mut Live,
        ids: &[NodeId],
        left: &[Whole],
        tokens: &[LocalId],
    ) {
        let mut union: HashSet<LocalId> = HashSet::default();
        for mine in left {
            union.extend(mine.live.iter().copied());
        }
        for t in tokens {
            union.remove(t);
        }
        for (bid, mine) in ids.iter().zip(left) {
            let extra = self.owned_extra(&mine.live, &union);
            self.drop_on_entry(*bid, extra);
        }
        self.overwrite(live, union);
    }

    /// Rewrites `live` to `to`, through its own changes, so a mark open around
    /// it can still take it back.
    fn overwrite(&self, live: &mut Live, to: HashSet<LocalId>) {
        let gone: Vec<LocalId> = live.iter().filter(|l| !to.contains(l)).collect();
        for l in gone {
            live.remove(&l);
        }
        for l in to {
            if !live.contains(&l) {
                self.enliven(live, l);
            }
        }
    }

    /// Drops `extra` at the entry of the branch at `node`, which reads none of
    /// it.
    ///
    /// A root a match holds open is never among them in a branch that always
    /// jumps: each jump keeps it live up to the jump ([`Scan::match_`]).
    fn drop_on_entry(&mut self, node: NodeId, extra: Vec<LocalId>) {
        for l in extra {
            self.push(node, Position::Before, RcOp::DecRef, Target::Local(l));
        }
    }

    /// `(theirs \ mine) ∩ owned`, sorted, reading whichever of `theirs` and
    /// [`Scan::owned`] is smaller.
    fn owned_extra(&self, mine: &HashSet<LocalId>, theirs: &HashSet<LocalId>) -> Vec<LocalId> {
        let wanted = |l: &LocalId| !mine.contains(l);
        let mut extra: Vec<LocalId> = if self.owned.len() < theirs.len() {
            self.owned
                .iter()
                .filter(|l| theirs.contains(l) && wanted(l))
                .collect()
        } else {
            theirs
                .iter()
                .copied()
                .filter(|l| self.owned.contains(l) && wanted(l))
                .collect()
        };
        extra.sort_by_key(|l| l.index());
        extra
    }

    /// `live ∩ owned`, sorted, reading whichever is smaller.
    fn owned_live(&self, live: &Live) -> Vec<LocalId> {
        let mut held: Vec<LocalId> = if self.owned.len() < live.len() {
            self.owned.iter().filter(|l| live.contains(l)).collect()
        } else {
            live.iter().filter(|l| self.owned.contains(l)).collect()
        };
        held.sort_by_key(|l| l.index());
        held
    }

    /// Drops, on the path a `?` leaves the function by, every owned local the
    /// abandoned continuation would have released.
    ///
    /// [`Scan::balance`] with the sibling's liveness fixed at "nothing": an
    /// early return reads none of what is live after the `?`, so all of it is
    /// extra. Counted-ness is not filtered here for the same reason it is not
    /// there — `lower` skips a local nothing has bound, and both backends make
    /// a reference operation on an uncounted type a no-op.
    ///
    /// `held` is [`Scan::owned_live`] of what is live after the `?`, taken
    /// before its operand is scanned, because the scan writes over that set.
    /// Each is still owned here: what the operand stops owning is a name it
    /// binds itself, never one live after it.
    fn escape(&mut self, node: NodeId, held: &[LocalId]) {
        for &l in held {
            let except = self.escape_except.iter().rev().find(|(r, _)| *r == l);
            let target = match except {
                Some((_, mask)) if *mask != 0 => Target::LocalExcept(l, *mask),
                _ => Target::Local(l),
            };
            self.push_escape(node, target);
        }
    }

    /// One drop on the escape path of the `?` at `node`, once.
    ///
    /// Two rules put things on that path and they overlap: an owned local live
    /// across the `?` ([`Scan::escape`]) may *also* be one whose drop an
    /// enclosing construct has deferred to its own [`Position::After`]
    /// ([`Scan::owe_on_escape`]). Releasing it twice is an over-decrement, and
    /// the set is what makes the second attempt a no-op.
    fn push_escape(&mut self, node: NodeId, target: Target) {
        if self.escaped.insert((node, target)) {
            self.push(node, Position::Escape, RcOp::DecRef, target);
        }
    }

    /// Scans one expression. `live` comes in as what is live *after* it and
    /// leaves as what is live before it. Emits every site the expression itself
    /// needs. [`Live`] says why it is one set, and [`Scan::branches`] how a
    /// branch shares it.
    ///
    /// The deferred drops this expression raises are its own: [`Scan::floor`]
    /// is what stops a construct nested inside it from flushing a drop a
    /// sibling raised, and it is restored so the parent can still flush both.
    fn expr(&mut self, e: &Expr, id: NodeId, live: &mut Live, mode: Mode) {
        let outer = std::mem::replace(&mut self.floor, self.pending.len());
        self.expr_at(e, id, live, mode);
        self.floor = outer;
    }

    fn expr_at(&mut self, e: &Expr, id: NodeId, live: &mut Live, mode: Mode) {
        match &e.kind {
            ExprKind::Local(l) => {
                self.used.insert(*l);
                if !self.is_counted(*l) {
                    return;
                }
                let last = !live.contains(l);
                if mode == Mode::Own {
                    // Either the binding is still needed after this — so the
                    // count this use takes has to be a new one — or nothing
                    // here owns a count to give away in the first place.
                    if !last || !self.owned.contains(l) {
                        self.push(id, Position::After, RcOp::IncRef, Target::Local(*l));
                    }
                } else if last && self.owned.contains(l) {
                    // Read for the last time and owned by this function: the
                    // drop belongs after whatever is reading it.
                    self.pending.push(*l);
                }
                self.enliven(live, *l);
            }
            ExprKind::Lambda {
                params: ps,
                captures,
                body,
            } => {
                // An environment is a construction over the captures, and the
                // body does not run here.
                for c in captures {
                    self.used.insert(*c);
                    if self.is_counted(*c) {
                        let last = !live.contains(c);
                        if !last || !self.owned.contains(c) {
                            self.push(id, Position::After, RcOp::IncRef, Target::Local(*c));
                        }
                        self.enliven(live, *c);
                    }
                }
                // Only `sharing` meets a lambda, since native runs
                // `middle::closures` first, so the body is scanned here: nothing
                // lifts it into a function with a plan of its own. It is a
                // scope that runs later and elsewhere, so it starts from an
                // empty liveness and leaves this scan's own bookkeeping alone
                // — including what it owns, which is [`Scan::enter_lambda`].
                let bid = self.child(id, 0);
                let outer = self.enter_lambda(ps, body);
                self.nested(body, bid);
                self.owned = outer;
            }
            ExprKind::Block { stmts, tail } => {
                // Decided before the scan, because the scan runs backwards and
                // reaches every use of a binding before its binder.
                let aliases = self.aliases(stmts, live);
                let children = stmts.len() + usize::from(tail.is_some());
                // Backwards: the tail first, then each statement, so a
                // binding's last use is known before its binder is reached.
                if let Some(t) = tail {
                    let tid = self.child(id, children.saturating_sub(1));
                    self.expr(t, tid, live, mode);
                    self.flush(tid);
                }
                for (k, s) in stmts.iter().enumerate().rev() {
                    let sid = self.child(id, k);
                    match s {
                        Stmt::Let { pattern, value, .. } => {
                            // One buffer for every `let`: nothing reads it
                            // past the initializer's scan.
                            let mut bound = std::mem::take(&mut self.binds);
                            bound.clear();
                            let room = bound.capacity();
                            pattern.binds(&mut bound);
                            grown(bound.capacity() > room);
                            bound.sort_by_key(|l| l.index());
                            // `let _ = f(ctx);` **binds nothing**, so there is
                            // no name for the "bound and never read" drop below
                            // to hang on and the value had nobody to release
                            // it: `let _ = assert.ok(store.read("a"));` leaked
                            // the `Str` the read answered. A statement that
                            // discards its value is a statement, whatever the
                            // keyword in front of it, so it is scanned as
                            // `Stmt::Expr` is — borrowed, and the temporary it
                            // built dropped after it.
                            if bound.is_empty() {
                                self.binds = bound;
                                self.expr(value, sid, live, Mode::Borrow);
                                self.drop_temporary(value, sid, sid);
                                self.flush(sid);
                                continue;
                            }
                            if bound.iter().any(|b| aliases.contains(b)) {
                                for b in &bound {
                                    live.remove(b);
                                }
                                self.binds = bound;
                                self.expr(value, sid, live, Mode::Borrow);
                                self.flush(sid);
                                continue;
                            }
                            // Bound and never read: dropped where it was bound
                            // rather than at the end. Which ones those are has
                            // to be decided *here*, because the liveness the
                            // initializer is scanned against is the one with
                            // the binding already removed — but the drops
                            // themselves are pushed below, after that scan.
                            let mut unread: Vec<LocalId> = Vec::new();
                            for b in &bound {
                                if self.is_counted(*b) {
                                    self.owned.insert(*b);
                                    if !live.contains(b) {
                                        unread.push(*b);
                                    }
                                    live.remove(b);
                                }
                            }
                            self.binds = bound;
                            self.expr(value, sid, live, Mode::Own);
                            // **After the initializer, and the ordering is the
                            // whole of it.** The initializer is scanned at
                            // *this* node, so its own operations land at
                            // `(sid, After)` too, and sites at one key run in
                            // the order they were pushed ([`FuncPlan::at`], and
                            // [`analyze`]'s sort is stable). Every shape that
                            // gives the binding a count puts an `incref`
                            // there — a projection out of an aggregate
                            // ([`Scan::projected`]), a second read of a local
                            // something after this still uses — so pushing the
                            // drop first made the pair *release then retain*.
                            //
                            // On a value whose count was one that is a
                            // use-after-free rather than a leak, and the counts
                            // balance either way, which is why
                            // [`check_balance`] never saw it: the release frees
                            // the block, the retain writes through a header the
                            // block cache is using as free-list storage, and
                            // the crash is an unrelated allocation later
                            // (`reports/llvm-parallel-listen-fix.md`). This is
                            // the order `Stmt::Expr` below always had.
                            for b in unread {
                                self.push(sid, Position::After, RcOp::DecRef, Target::Local(b));
                            }
                            self.flush(sid);
                        }
                        Stmt::Expr(x) => {
                            self.expr(x, sid, live, Mode::Borrow);
                            self.drop_temporary(x, sid, sid);
                            self.flush(sid);
                        }
                    }
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let then_id = self.child(id, 1);
                let else_id = self.child(id, 2);
                let ids = [then_id, else_id];
                let mut rows: [(u32, (&Expr, NodeId)); 2] = [
                    (self.size(then_id), (then, then_id)),
                    (self.size(else_id), (else_, else_id)),
                ];
                let tick = live.tick();
                // Both branches have to jump for the `if` to, so each is asked
                // on its own: a jump in one left `diverged` set across the
                // other, and the drops a fall-through owed went before the
                // jumps alone.
                let mut every = true;
                let (left, jumps, _) = self.scoped(|me| {
                    me.branches(id, live, &mut rows, &mut |me, &mut (branch, bid), live| {
                        me.diverged = false;
                        me.expr(branch, bid, live, mode);
                        me.flush(bid);
                        every &= me.diverged;
                    })
                });
                self.balance(live, tick, &ids, left, &[]);
                let cid = self.child(id, 0);
                self.expr(cond, cid, live, Mode::Borrow);
                // What the condition read for the last time is dropped after
                // the branches, not between the test and the jump — unless
                // both branches jump, in which case "after" never runs and the
                // drop belongs before each jump instead. A branch only diverges
                // by jumping, so then `jumps` holds each one.
                if every {
                    self.flush_at(&jumps);
                    self.diverged = true;
                } else {
                    self.flush(id);
                }
            }
            ExprKind::Match { scrutinee, arms } => self.match_(scrutinee, arms, id, live, mode),
            // A loop is always a whole function body, and its entries are
            // alternative starting points chosen by the caller. The loop's
            // variables are the function's parameters, which is why nothing
            // extra is owned here.
            //
            // **Deliberately not balanced against each other**, which is what
            // makes them unlike a `match`'s arms. A merged group's entries own
            // *disjoint* prefixes of the parameter list
            // (`tail_calls::shared_slots`): a slot beyond an entry's own arity
            // is never passed on the path that entry runs on, so
            // `lower::pad` hands it `undef` — and balancing made the entry
            // release that. Issue #29, where a two-function walk released a
            // register nobody had written. A single-entry loop has nothing to
            // balance against, so the two readings only ever differed for a
            // merged group. `tail_calls` is the other half: an entry binds and
            // drops a slot it owns and does not read, so the disposal is
            // written where only that entry runs it.
            ExprKind::Loop { entries } => {
                let (_, _, diverged) = self.scoped(|me| {
                    let mut union: HashSet<LocalId> = HashSet::default();
                    for (k, entry) in entries.iter().enumerate() {
                        let eid = me.child(id, k);
                        let mark = live.mark();
                        me.expr(entry, eid, live, mode);
                        me.flush(eid);
                        union.extend(live.iter());
                        live.undo(mark);
                    }
                    me.overwrite(live, union);
                });
                if diverged {
                    self.diverged = true;
                }
            }
            // A jump: the values go into the loop's variables and nothing
            // after it runs. So the arguments are scanned against an *empty*
            // liveness — which is what makes a value built in this iteration
            // and not carried through it a last use, and therefore a drop
            // before the back edge rather than a block leaked per iteration.
            ExprKind::Continue { func, args, .. } => {
                let ownership = self.ownership;
                let row: &[ir::Ownership] = match func {
                    Some(f) => ownership.get(*f),
                    // Back into the enclosing loop, whose variables are this
                    // function's own parameters.
                    None => self.self_params,
                };
                let key = jump_key(id, args, self);
                live.clear();
                // **A root [`Scan::match_`] holds open lives until the jump.**
                // An argument may be a payload bound out of it, and the jump
                // is what retains that payload, so a drop anywhere before it
                // frees what the jump is about to retain: a descent that read
                // `child` out of `children`, and then the sibling before it,
                // released `children` after that last read. Unless an
                // argument hands the root on, as `loop(xs.push(ctx, x))` does.
                let mut holding = self.held.clone();
                holding.sort_by_key(|l| l.index());
                holding.dedup();
                holding.retain(|&r| !self.takes(e, r));
                for &r in &holding {
                    self.enliven(live, r);
                }
                for (k, arg) in args.iter().enumerate().rev() {
                    let aid = self.child(id, k);
                    let m = match row.get(k) {
                        Some(ir::Ownership::Borrow) => Mode::Borrow,
                        _ => Mode::Own,
                    };
                    self.expr(arg, aid, live, m);
                    if m == Mode::Borrow {
                        self.drop_temporary(arg, aid, key.0);
                    }
                }
                // Still live before the jump: the code ahead of it is not
                // where the root dies.
                for r in holding {
                    self.push(key.0, key.1, RcOp::DecRef, Target::Local(r));
                }
                // Everything this iteration still holds and is not passing on
                // dies here; the drops go before the jump, because after it is
                // the next iteration's header.
                self.flush_at(&[key]);
                self.jumps.push(key);
                self.diverged = true;
            }
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                self.short_circuit(id, lhs, rhs, live)
            }
            ExprKind::Try { base, kind } => {
                // An early exit leaves the function, so nothing after it runs.
                // Scanning the operand in the enclosing liveness is what keeps
                // a drop off a path that never reached it.
                let bid = self.child(id, 0);
                // Recorded before the operand is scanned, because a `?`
                // inside the operand of another one is inside *this* node's
                // subtree too and owes the same drops. [`Scan::push`] is what
                // reads it.
                self.tries.push(id);
                let held = self.owned_live(live);
                // A tail-shaped operand is owned for a projection's reason
                // ([`Scan::tail_shaped_base`]), and [`fresh_leaf`] agrees.
                let bmode = if self.tail_shaped_base(base) {
                    Mode::Own
                } else {
                    mode
                };
                // **A lent `?` is a projection.** Its payload is words copied
                // out of the operand, with no count of its own, so whatever
                // owns the operand has to outlive the parent that reads them —
                // [`Scan::project`], below — and on the failing path the error
                // handed back needs a count of its own. Where the operand is a
                // local this function owns, the local's release on that path
                // is that count; anywhere else the error is retained.
                if bmode == Mode::Borrow
                    && (!fresh(base, self.lends) || (self.opts.sharing && self.lent_rooted(base)))
                    && *kind == OptionOrResult::Result
                {
                    match base.kind {
                        ExprKind::Local(r) if self.owned.contains(&r) => {
                            self.escaped.insert((id, Target::Local(r)));
                        }
                        _ => self.push(id, Position::Escape, RcOp::IncRef, Target::Node(bid)),
                    }
                }
                self.expr(base, bid, live, bmode);
                // ...and the other half of that sentence: *because* nothing
                // after it runs, the drops the continuation would have
                // performed never happen on the escape path, and every owned
                // local still live there is leaked. `?` is a two-way branch
                // whose cold arm returns, so it wants exactly what
                // [`Scan::balance`] gives a branch whose sibling reads more
                // than it does — `live ∩ owned`, dropped at the entry of the
                // arm that reads nothing. `Position::Escape` is that entry.
                //
                // `live` rather than `out`: a local the operand *consumed* is
                // read for the last time before the branch and is gone by it,
                // and releasing it here would be the second release of one
                // reference. What survives into the escape is what the code
                // after the `?` would have gone on to read.
                self.escape(id, &held);
                self.project(id, bmode);
            }
            // A projection reads its base without taking it, which is the whole
            // of borrowing at the tree level. What it *produces* is a reference
            // the parent still owns, so taking it needs a count of its own —
            // and where the base is a temporary, the base dies here.
            // [`Scan::projected`] is both halves.
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::CtxGet { base, .. } => {
                if self.inline_read(e) {
                    return;
                }
                // A field taken out of a struct this read is the last use of
                // keeps the count the struct held for it, and the struct's
                // other fields are released here, rather than a retain of the
                // field and a release of the whole struct.
                if let Some((root, mask)) = self.moved_from_dying(e, base, live, mode) {
                    self.used.insert(root);
                    self.enliven(live, root);
                    self.push(
                        id,
                        Position::After,
                        RcOp::DecRef,
                        Target::LocalExcept(root, mask),
                    );
                    return;
                }
                let bid = self.child(id, 0);
                let bmode = if self.tail_shaped_base(base) {
                    Mode::Own
                } else {
                    Mode::Borrow
                };
                let base_dead = dead_after(borrowed_root(base, self.lends), live);
                let path_dead = dead_after(field_root(e), live);
                self.expr(base, bid, live, bmode);
                self.projected(e, base, id, bid, mode, base_dead);
                if let Some(root) = self.no_reference_path(e) {
                    if path_dead {
                        live.remove(&root);
                    }
                }
            }
            ExprKind::Index { base, index, .. } => {
                let root = borrowed_root(base, self.lends);
                let base_dead = dead_after(root, live);
                // The element is loaded after the index runs, so a read of
                // the base's root inside the index, as in
                // `xs[xs.length() - 1]`, is not its last: the root is live
                // across the index, and dies at the load if it dies here.
                root.into_iter().for_each(|r| self.enliven(live, r));
                let iid = self.child(id, 1);
                self.expr(index, iid, live, Mode::Borrow);
                root.filter(|_| base_dead)
                    .into_iter()
                    .for_each(|r| live.remove(&r));
                let bid = self.child(id, 0);
                let bmode = if self.tail_shaped_base(base) {
                    Mode::Own
                } else {
                    Mode::Borrow
                };
                self.expr(base, bid, live, bmode);
                self.projected(e, base, id, bid, mode, base_dead);
            }
            // A functional update **consumes** its base: what comes out is a
            // new value and the old one has no reader left. The projections
            // the update reads out of the base keep it live across its own
            // siblings, so the generic scan sees the base read as a
            // duplication — true of a count, false of a reference. Under
            // `sharing` the base is scanned last and borrowed, which is what
            // makes `S { ..s, xs: s.xs.push(x) }` write through in a loop.
            //
            // Past the base, the update's *own* reads of it: `S { ..s, xs:
            // s.xs.push(x), ys: s.ys.push(y) }` reads `s` twice, and the scan
            // reaching `s.xs` sees `s` still live for `s.ys`. That is no second
            // reference to what `s.xs` holds when each field is read once and
            // replaced, which [`handed_on_fields`] decides and
            // [`Scan::hands_on`] asks.
            ExprKind::StructUpdate { base, updates, .. }
                if self.opts.sharing && dies_here(base, &self.owned, live) =>
            {
                let handed = match &base.kind {
                    ExprKind::Local(root) => {
                        handed_on_fields(*root, updates).map(|fields| (*root, fields))
                    }
                    _ => None,
                };
                let pushed = handed.is_some();
                self.handed_on.extend(handed);
                for (k, (_, value)) in updates.iter().enumerate().rev() {
                    let kid = self.child(id, k + 1);
                    self.expr(value, kid, live, Mode::Own);
                    self.held_until_taken(id, value, kid);
                }
                if pushed {
                    self.handed_on.pop();
                }
                let bid = self.child(id, 0);
                self.expr(base, bid, live, Mode::Borrow);
                self.flush(id);
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                match (!self.opts.sharing)
                    .then(|| self.dying_base(base, live))
                    .flatten()
                {
                    Some(root) => self.update_dying(root, base, updates, id, live),
                    None => self.children(e, id, live),
                }
            }
            ExprKind::CallFunc { func, args } if self.lends.get(*func).is_some() => {
                self.lent_call(e, args, id, live, mode, self.lends.get(*func).unwrap_or(0));
            }
            // `list.get` on JavaScript hands back the element itself, unmarked,
            // where the native one retains it. So a caller that keeps what it
            // got marks it, as it would a field it read.
            ExprKind::CallFunc { func, .. } if *self.lent.get(*func) => {
                self.children(e, id, live);
                if mode == Mode::Own && self.counted_ty(&e.ty.clone()) {
                    self.push(id, Position::After, RcOp::IncRef, Target::Node(id));
                }
            }
            // A value a lending function answers, built out of words of the
            // argument it lends out of: its parts are read, not taken.
            ExprKind::StructLit { .. } | ExprKind::EnumLit { .. } | ExprKind::Tuple(_)
                if mode == Mode::Borrow
                    && self.lent_builds.contains(&std::ptr::from_ref(e).addr()) =>
            {
                for (k, kid) in kids(e).iter().enumerate().rev() {
                    let kid_id = self.child(id, k);
                    self.expr(kid, kid_id, live, Mode::Borrow);
                }
                self.flush(id);
            }
            ExprKind::StructLit { .. } | ExprKind::EnumLit { .. } | ExprKind::Tuple(_)
                if self.opts.sharing =>
            {
                // Only a local read field by field can be rebuilt from, so
                // most literals have none to look for.
                let handed = if self
                    .field_reads
                    .iter()
                    .any(|(r, _)| self.owned.contains(r) && !live.contains(r))
                {
                    rebuilt_from(&kids(e), &self.owned, live)
                } else {
                    Vec::new()
                };
                let n = handed.len();
                self.handed_on.extend(handed);
                self.children(e, id, live);
                self.handed_on
                    .truncate(self.handed_on.len().saturating_sub(n));
            }
            _ => self.children(e, id, live),
        }
    }

    /// A call to a function that lends its answer out of argument `at`
    /// ([`infer_lent`]), which is a projection of that argument.
    ///
    /// The answer has no count of its own, so the argument has to outlive
    /// whoever reads it. Where the argument is a projection of a name, that
    /// is [`Scan::project`]'s deferral: a borrowing parent reads the answer
    /// and the drop of the name waits for it, and an owning one takes a count
    /// first. Where it is anything else, a temporary the call's own scan
    /// releases after it, the answer takes a count before that release, and
    /// [`fresh`] calls it a temporary the parent drops.
    fn lent_call(
        &mut self,
        e: &Expr,
        args: &[Expr],
        id: NodeId,
        live: &mut Live,
        mode: Mode,
        at: usize,
    ) {
        let named = args
            .get(at)
            .is_some_and(|a| borrowed_root(a, self.lends).is_some());
        // A lending function answers a counted type (`infer_lent`).
        let counts = mode == Mode::Own || !named;
        if counts {
            self.push(id, Position::After, RcOp::IncRef, Target::Node(id));
        }
        self.children_then(e, id, live, counts);
    }

    /// Whether every value `e` can answer is `list.get`'s under `sharing`
    /// ([`Scan::lent`]), which a `match` reads like a field rather than taking
    /// it apart.
    fn lent_value(&self, e: &Expr) -> bool {
        all_tails(
            e,
            &mut |t| matches!(&t.kind, ExprKind::CallFunc { func, .. } if *self.lent.get(*func)),
        )
    }

    /// Whether `e` is a projection/unwrap chain rooted in a `lent` intrinsic
    /// (`list.at`/`list.get` under `sharing`), which returns an unmarked
    /// element borrowed from its list argument.
    fn lent_rooted(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::CallFunc { func, .. } => *self.lent.get(*func),
            ExprKind::Field { base, .. }
            | ExprKind::TupleIndex { base, .. }
            | ExprKind::CtxGet { base, .. }
            | ExprKind::Index { base, .. }
            | ExprKind::Try { base, .. } => self.lent_rooted(base),
            _ => false,
        }
    }

    /// A `match`, which is where ownership of a *payload* is decided.
    ///
    /// If the scrutinee is a local whose last use this is, the match consumes
    /// it: the payloads it binds are increfed out of the value and the value
    /// itself is dropped, which makes it a dying value.
    fn match_(
        &mut self,
        scrutinee: &Expr,
        arms: &[typed::Arm],
        id: NodeId,
        live: &mut Live,
        mode: Mode,
    ) {
        let token = match &scrutinee.kind {
            ExprKind::Local(l)
                if self.is_counted(*l) && self.owned.contains(l) && !live.contains(l) =>
            {
                Some(*l)
            }
            _ => None,
        };
        let parts = match token {
            Some(_) => Vec::new(),
            None => self.split(scrutinee, arms, live),
        };
        let owns = token.is_some() || !parts.is_empty();
        // A block with nothing but a tail that reads words of a local is
        // that read: `middle::inline` writes `match ({ lookup(m.root, k) })`
        // for `match (m.get(k))`, and `match ({ { lookup(s.slots.root, id) } })`
        // for a method that calls `get`. It binds words of the local, as the
        // bare read would, so it is neither built nor owned here, and the
        // local is held across the arms as it is for the bare read.
        //
        // Not under a jump. A loop that matched on a lookup in its state and
        // handed the state on to its next round, `.Some(x) => loop(ctx,
        // step(ctx, rest(ctx, s), x))`, crashed that way; it is owned, as
        // before.
        let peeled = Some(tail_of(scrutinee))
            .filter(|t| !std::ptr::eq(*t, scrutinee) && !self.opts.sharing)
            .filter(|t| borrowed_root(t, self.lends).is_some())
            .filter(|_| !self.jumps_within(id));
        // A scrutinee the match built dies with it, so its arms take it apart
        // too ([`Scan::arm`]). Only where no arm needs the whole value kept.
        // Under `sharing` the names then own what they bind, as a `let`'s
        // do, so `(.Some(x), rest) => drain(rest)` hands `rest` on unmarked.
        // A tuple of such reads is read the same way, element by element
        // ([`Scan::lent_tuple`]): `match ((a, b))` over two parameters, or
        // `match ((keys[i], keys[j]))`. Built and owned, it took a count of
        // every element, released them all after the arms, and made a
        // parameter it named owned, so every caller took a count to pass it.
        let lent_tuple = if owns {
            None
        } else {
            self.lent_tuple(scrutinee, id)
        };
        let built = (!owns
            && peeled.is_none()
            && lent_tuple.is_none()
            && (fresh(scrutinee, self.lends) || compound(scrutinee))
            && !self.lent_value(scrutinee)
            && self.counted_ty(&scrutinee.ty.clone())
            && arms.iter().all(|a| {
                a.guard.is_none() && (!binds_something(&a.pattern) || self.apart(&a.pattern))
            }))
        .then(|| self.child(id, 0));
        // A scrutinee that is a **projection of a local** binds payloads that
        // are words copied out of that local's block, with no count of their
        // own — exactly the alias [`Scan::children`] keeps open across a
        // construct's siblings, one construct over. The arms are what read
        // those words, so the local has to outlive *them*, and an arm that
        // happens to hold the local's last use — `match (s.outcome) { .A { id,
        // flush, .. } => f(s.manager, flush) }` — otherwise drops it between
        // the payload binding and the read, which freed `flush`'s block and
        // handed it straight back to the next allocation in the same
        // expression. Issue #39: a wrong answer rather than a crash, and only
        // where the arm reads a *sibling* field, because that is what puts the
        // last use inside the arm.
        //
        // So the root is held live across the arms and dropped by this
        // construct instead, which is [`Scan::children`]'s deferral verbatim.
        // An uncounted scrutinee read out of the local's own value
        // ([`Scan::inline_read`]) binds no words of any block, so there is
        // nothing for the arms to keep alive, and neither do arms that bind
        // nothing and have no guard: `.Some(_) => update(xs)` may then take
        // `xs` unshared.
        let inline = self.inline_read(scrutinee);
        let reads_words = arms
            .iter()
            .any(|a| a.guard.is_some() || binds_something(&a.pattern));
        // The roots: one for a projection, one per local a lent tuple's
        // elements are read out of.
        let roots: Vec<LocalId> = match (token, &lent_tuple) {
            (Some(_), _) => Vec::new(),
            _ if owns || inline || !reads_words => Vec::new(),
            (None, Some(roots)) => roots.clone(),
            (None, None) => borrowed_root(peeled.unwrap_or(scrutinee), self.lends)
                .filter(|r| self.is_counted(*r) && self.owned.contains(r))
                .into_iter()
                .collect(),
        };
        let kept: Vec<LocalId> = roots
            .iter()
            .copied()
            .filter(|r| !live.contains(r))
            .collect();
        // Only the arms that read words need the root: each of those holds it
        // and drops it after its own body. One that binds nothing and has no
        // guard is left to dispose of it like any other local, so `.None =>
        // note(log)` hands `log` on unshared beside `.Some(n) => …`. Under a
        // jump the arms are kept whole and the root is held across all of
        // them, as below.
        let jumps = self.jumps_within(id);
        let per_arm: &[LocalId] = if jumps { &[] } else { &kept };
        let held = self.held.len();
        if jumps {
            for r in &kept {
                self.enliven(live, *r);
            }
            // Held under a jump even when something after the match keeps
            // the root live: an enclosing `&&` that defers its drop past the
            // whole expression, say. The jump forgets that liveness all the
            // same, and `balance` would drop the root at the jumping arm's
            // entry, before the jump retains the payload it hands on.
            self.held.extend(roots.iter().copied());
        }
        let mut gids: Vec<Option<NodeId>> = Vec::new();
        let mut ids: Vec<NodeId> = Vec::new();
        // The scrutinee is child 0; each arm's guard, if it has one, then its body.
        let mut k = 0;
        let mut next = || {
            k += 1;
            self.child(id, k)
        };
        for a in arms {
            let gid = if a.guard.is_some() {
                Some(next())
            } else {
                None
            };
            ids.push(next());
            gids.push(gid);
        }
        let mut rows: Vec<_> = arms
            .iter()
            .zip(ids.iter().zip(&gids))
            .map(|(a, (&b, &g))| (self.size(b) + g.map_or(0, |g| self.size(g)), (a, b, g)))
            .collect();
        let outer_jumps = std::mem::take(&mut self.jumps);
        let outer_diverged = std::mem::replace(&mut self.diverged, true);
        let tick = live.tick();
        let left = self.branches(id, live, &mut rows, &mut |me, (a, bid, gid), live| {
            let reads = a.guard.is_some() || binds_something(&a.pattern);
            let holds: &[LocalId] = if reads { per_arm } else { &[] };
            // An arm that hands a root on, `.Some(l) => send(ctx, c, l)`,
            // would find it held and every part of it shared. So its names
            // take counts of their own at its entry instead, and the roots
            // are its own to hand on. Not under a guard, whose names are
            // lent and whose arm may not run.
            let retains = a.guard.is_none() && holds.iter().any(|r| me.takes(&a.body, *r));
            let holds: &[LocalId] = if retains { &[] } else { holds };
            for r in holds {
                me.enliven(live, *r);
            }
            me.arm(a, *gid, *bid, live, mode, (token, &parts), built, retains);
            for r in holds {
                me.push(*bid, Position::After, RcOp::DecRef, Target::Local(*r));
            }
        });
        let arm_jumps = std::mem::replace(&mut self.jumps, outer_jumps);
        self.jumps.extend(arm_jumps.iter().copied());
        let arms_diverged = std::mem::replace(&mut self.diverged, outer_diverged);
        // Whether the code after the arms is reachable at all.
        let falls_through = !arms_diverged || arm_jumps.is_empty();
        // **The root held open across the arms is never dropped at an arm's
        // entry.** An arm ending in a `Continue` is scanned against an empty
        // liveness, and a drop at its entry freed the block the arm's payload
        // bindings point into, before the arm read them: `ui/node`'s
        // `nodeLines` released the node it had matched on and *then* called
        // the closure out of its `.Computed` payload (issue #65). So each jump
        // keeps the root live up to itself and drops it there, past every
        // argument ([`ExprKind::Continue`] in [`Scan::expr_at`]).
        // A consumed scrutinee is disposed of by every arm — at the entry where
        // the arm does not read it, at its own last use where it does — so it
        // is out of the balancing question entirely. Leaving it in made
        // `balance` add, to each arm that was done with it, the drop that arm
        // had already been given: two decrements against one count.
        let tokens: Vec<LocalId> = token
            .into_iter()
            .chain(parts.iter().flatten().copied())
            .collect();
        self.balance(live, tick, &ids, left, &tokens);
        if !parts.is_empty() {
            self.split.push(id);
        }
        self.held.truncate(held);
        let sid = self.child(id, 0);
        // A counted compound scrutinee is owned for `Scan::children`'s reason:
        // borrowed, its tail's alias would be dropped inside it, before the
        // arms read the payload.
        let promoted = !owns
            && peeled.is_none()
            && lent_tuple.is_none()
            && compound(scrutinee)
            && self.counted_ty(&scrutinee.ty.clone());
        let smode = if owns || promoted {
            Mode::Own
        } else {
            Mode::Borrow
        };
        // The scrutinee's read of the root held open is never its last: the
        // arms, or the code after them, dispose of it.
        for r in &kept {
            self.enliven(live, *r);
        }
        if lent_tuple.is_some() {
            self.lent_builds.push(std::ptr::from_ref(scrutinee).addr());
        }
        self.expr(scrutinee, sid, live, smode);
        // A scrutinee read for the last time is dropped after the arms, which
        // are the things reading what it holds — a payload binding points into
        // it, so dropping at an arm's entry would free what the arm is about
        // to read. Where every arm jumps there is no "after the arms", and the
        // last point before each back edge is where it goes instead.
        //
        // The root held open above is dropped here, past every arm that read
        // words out of it — the same handover [`Scan::children`] makes to its
        // own `flush` below. An arm that jumps took its own drop above, and a
        // `Continue` is a tail call, so exactly one of the two runs on any
        // path.
        //
        // Where every arm jumps, each arm has disposed of the root already:
        // one that reads it at its last read, one that doesn't at its back
        // edges above. Dropping it again before every jump released it twice
        // in an arm that handed it on, as in `.A => loop(xs.push(ctx, r))`.
        if jumps && falls_through {
            self.pending.extend(kept.iter().copied());
        }
        if falls_through {
            self.flush(id);
        } else {
            self.flush_at(&arm_jumps);
            self.diverged = true;
        }
        // A scrutinee the match *built* has no binding and no owner: the arms
        // increfed what they kept out of it (`owns` is false, so every payload
        // use takes a count of its own), and after them nothing names it.
        // `match (q.pop(ctx))` leaked the `Option` and, with it, the lists the
        // queue it answered still pointed at.
        //
        // A path out of the arms either takes a back edge or falls through, and
        // never both — a `Continue` is a tail call, so everything on the path
        // that reaches one ends there. So the drop goes before *every* jump and
        // after the arms, and exactly one of the two runs. Emitting it only
        // after the arms when some arm jumped is what leaked one queue per
        // iteration of `match (q.pop(ctx)) { .Some(..) => drain(..), .None => acc }`:
        // the recursive arm is the back edge, the `.None` arm is the
        // fall-through, and only the second was disposing of the `Option`.
        if !owns
            && built.is_none()
            && lent_tuple.is_none()
            && (fresh(scrutinee, self.lends) || promoted)
            && self.counted_ty(&scrutinee.ty.clone())
        {
            for (node, at) in &arm_jumps {
                self.push(*node, *at, RcOp::DecRef, Target::Node(sid));
            }
            if falls_through {
                self.push(id, Position::After, RcOp::DecRef, Target::Node(sid));
            }
        }
        // Deliberately *not* removed from `live`: the scrutinee is read here,
        // so it is live before this expression however the arms dispose of it.
        // Removing it made a second consuming `match` on the same local — a
        // shape the standard library does not have and a program can — look
        // like a first use, so both matches emitted a drop.
    }

    /// The locals this function owns that a tuple scrutinee's counted
    /// elements are words of, where every one of them is a projection of a
    /// local ([`borrowed_root`]): a match reads such a tuple element by
    /// element, as it reads a single projection, and holds each root across
    /// the arms that read words. `None` where the scrutinee is anything
    /// else, where no element is counted, and under `sharing`.
    ///
    /// An element in a block with nothing but a tail is that tail, as for a
    /// whole scrutinee, and not under a jump, for the same reason.
    fn lent_tuple(&mut self, scrutinee: &Expr, id: NodeId) -> Option<Vec<LocalId>> {
        let ExprKind::Tuple(elems) = &scrutinee.kind else {
            return None;
        };
        if self.opts.sharing {
            return None;
        }
        let mut roots: Vec<LocalId> = Vec::new();
        let mut counted = false;
        for e in elems {
            if !self.counted_ty(&e.ty.clone()) {
                continue;
            }
            let t = tail_of(e);
            if fresh(t, self.lends) || (!std::ptr::eq(t, e) && self.jumps_within(id)) {
                return None;
            }
            let r = borrowed_root(t, self.lends)?;
            counted = true;
            // `owned` holds counted locals only.
            if self.owned.contains(&r) && !roots.contains(&r) {
                roots.push(r);
            }
        }
        counted.then_some(roots)
    }

    /// One arm of [`Scan::match_`], scanned from what is live after the match:
    /// what its pattern binds, its body, then its guard. With `retains`, each
    /// name the body reads takes a count of its own at the entry.
    #[allow(clippy::too_many_arguments)]
    fn arm(
        &mut self,
        a: &typed::Arm,
        gid: Option<NodeId>,
        bid: NodeId,
        live: &mut Live,
        mode: Mode,
        (token, parts): (Option<LocalId>, &[Option<LocalId>]),
        built: Option<NodeId>,
        retains: bool,
    ) {
        let owns = token.is_some()
            || !parts.is_empty()
            || retains
            || (built.is_some() && binds_something(&a.pattern));
        let mut bound: Vec<LocalId> = Vec::new();
        a.pattern.binds(&mut bound);
        bound.sort_by_key(|l| l.index());
        // A `..rest` binding is a block this arm allocates, not a piece of
        // the scrutinee: both backends' `ArraySlice` calls the allocator,
        // copies and retains every element. So the arm owns it however the
        // scrutinee is held, and it takes no count out of the scrutinee.
        let mut fresh_bound: Vec<LocalId> = Vec::new();
        a.pattern.fresh_binds(&mut fresh_bound);
        fresh_bound.retain(|b| self.is_counted(*b));
        fresh_bound.sort_by_key(|l| l.index());
        for b in &fresh_bound {
            self.owned.insert(*b);
        }
        if owns {
            for b in &bound {
                if self.is_counted(*b) {
                    self.owned.insert(*b);
                }
            }
        }
        // What the guard reads that is live after the match, asked before the
        // body is scanned into the same set.
        let after_match: Vec<LocalId> = match &a.guard {
            Some(g) => {
                let mut read: Vec<LocalId> = Vec::new();
                collect_locals(g, &mut read);
                read.retain(|l| live.contains(l));
                read
            }
            None => Vec::new(),
        };
        let before_arm = std::mem::replace(&mut self.diverged, false);
        self.expr(&a.body, bid, live, mode);
        self.flush(bid);
        // Every arm has to jump for the match to.
        self.diverged = before_arm && self.diverged;
        // What the *body* reads, asked before a guard is scanned into the same
        // set: the guard has run by the entry, and held what it read as
        // borrowed.
        let used: Vec<LocalId> = if token.is_some() || retains {
            bound
                .iter()
                .copied()
                .filter(|b| live.contains(b) && !fresh_bound.contains(b))
                .collect()
        } else {
            Vec::new()
        };
        // Whether the body reads a consumed scrutinee, asked before a guard
        // that reads it is scanned into the same set.
        let body_reads_token = token.is_some_and(|t| live.contains(&t));
        if let (Some(g), Some(gid)) = (a.guard.as_ref(), gid) {
            // A guard is speculative: when it is false the *next* arm runs,
            // so the guard is not the last use of anything, even a value it
            // hands to a callee that owns it — `match (k) { _ if take(v) =>
            // …, .A => … }` reaches `.A` with `v` already consumed. Scanned
            // as an ordinary last use, `take(v)`'s release is the arm's only
            // one, and the fall-through arm releases `v` a second time
            // (issue #198, a query filter's heap `Str` freed a recompute
            // early). So every owned counted local the guard reads is forced
            // live across it: a consuming use is then a duplicating one and
            // takes a retain, and the guard nets to zero on ownership. What
            // the arm body does not go on to use is released at its entry,
            // which the fall-through never reaches — the arm it lands on
            // releases its own copy there instead. A consumed scrutinee is
            // left to the match's own disposal, and a pattern binding to the
            // arm's.
            //
            // The local a *projection* scrutinee is read out of is held like
            // any other. `match (item.kind) { .B if item.name.length() > 99
            // => 2, .B => 3 }` reads an uncounted field, so the match keeps
            // nothing open for it, and the guard was `item`'s last use: it
            // released `item` on the false path too, and the arm it fell to
            // released it again (issue #304).
            let mut held: Vec<LocalId> = Vec::new();
            collect_locals(g, &mut held);
            held.retain(|l| {
                self.is_counted(*l)
                    && self.owned.contains(l)
                    && !bound.contains(l)
                    && token != Some(*l)
            });
            held.sort_by_key(|l| l.index());
            held.dedup();
            // Two questions about the body's set, asked before the guard is
            // scanned into it.
            let unread: Vec<LocalId> = held
                .iter()
                .copied()
                .filter(|l| !live.contains(l) && !after_match.contains(l))
                .collect();
            let was_guarded: Vec<bool> = fresh_bound
                .iter()
                .map(|b| live.contains(b) || held.contains(b))
                .collect();
            for l in &held {
                self.enliven(live, *l);
            }
            // So is a consumed scrutinee, released at the arm's entry below: a
            // false guard that released it left the next arm a freed one (#345).
            if let Some(t) = token {
                self.enliven(live, t);
            }
            // The names the pattern binds out of a consumed scrutinee take
            // their counts at the arm's entry, which is *after* the guard:
            // while it runs they are words of the scrutinee with no count of
            // their own, so the guard holds them as borrowed. Owned, the
            // guard's last read of one released it, on the path that falls
            // through too — and the arm it fell to released the scrutinee
            // that still held it, so a heap value the guard read was freed
            // twice (issue #231).
            let lent: Vec<LocalId> = if owns {
                bound
                    .iter()
                    .copied()
                    .filter(|b| !fresh_bound.contains(b) && self.owned.remove(b))
                    .collect()
            } else {
                Vec::new()
            };
            self.expr(g, gid, live, Mode::Borrow);
            self.flush(gid);
            self.owned.extend(lent);
            // A `..rest` binding the guard did not release itself is still
            // owned when the guard is false, and the arm that drops it at its
            // entry is not the one the match goes on to.
            for (b, guarded) in fresh_bound.iter().zip(was_guarded) {
                if guarded || !live.contains(b) {
                    self.push(gid, Position::Rejected, RcOp::DecRef, Target::Local(*b));
                }
            }
            for l in unread {
                self.push(bid, Position::Before, RcOp::DecRef, Target::Local(l));
            }
        }
        // A fresh binding the arm never reads is dropped where it is bound, for
        // the reason `Stmt::Let` drops one: the allocation happened whether or
        // not a use for it did.
        for b in &fresh_bound {
            if !live.contains(b) {
                self.push(bid, Position::Before, RcOp::DecRef, Target::Local(*b));
            }
        }
        if !parts.is_empty() {
            self.arm_parts(a, bid, live, parts, &fresh_bound);
            for b in &bound {
                live.remove(b);
            }
            return;
        }
        // A scrutinee the arm is done with is taken apart: each name keeps the
        // count the scrutinee held for it, and an unread name is released here.
        // Never under a guard, which holds the token and rules out `built`.
        // Under `sharing` each name owns its piece rather than being marked,
        // and JavaScript passes it the scrutinee's own mark instead.
        let moves = (token.is_some_and(|t| !live.contains(&t)) || built.is_some())
            && binds_something(&a.pattern)
            && self.apart(&a.pattern);
        if moves {
            self.taken_apart.push(bid);
            if self.boxed {
                self.unboxes.push(bid);
            }
            if self.opts.sharing {
                for b in &bound {
                    if self.is_counted(*b) {
                        self.inherited.push(*b);
                    }
                }
            }
            for b in &bound {
                if !live.contains(b) && self.is_counted(*b) {
                    self.push(bid, Position::Before, RcOp::DecRef, Target::Local(*b));
                }
            }
        } else if let Some(t) = token {
            // `used` is read from `live`, which holds only counted names.
            for b in used {
                self.push(bid, Position::Before, RcOp::IncRef, Target::Local(b));
            }
            // The entry drop is for an arm that is *done* with the
            // scrutinee. An arm that still reads it — `assert.some`'s
            // `.None => failExpected("some", o)` — has already had its own
            // last-use drop placed after the read, and a second one here
            // would take the count to zero before the arm ran.
            if !body_reads_token {
                self.push(bid, Position::Before, RcOp::DecRef, Target::Local(t));
            }
        } else if let Some(sid) = built {
            self.push(bid, Position::Before, RcOp::DecRef, Target::Node(sid));
        } else if retains {
            for b in used {
                self.push(bid, Position::Before, RcOp::IncRef, Target::Local(b));
            }
        }
        for b in &bound {
            live.remove(b);
        }
    }

    /// [`Scan::arm`] for a [`FuncPlan::split`] match, where each element of
    /// the tuple is a scrutinee of its own. One the body reads is the body's
    /// to dispose of, and each of its names the body reads takes a count of
    /// its own at the entry. One the arm is done with is taken apart, as
    /// [`Scan::arm`] takes apart a whole scrutinee, where its pattern can be;
    /// otherwise its names take counts in the same way and it is released at
    /// the entry.
    fn arm_parts(
        &mut self,
        a: &typed::Arm,
        bid: NodeId,
        live: &Live,
        parts: &[Option<LocalId>],
        fresh_bound: &[LocalId],
    ) {
        let mut retained: Vec<LocalId> = Vec::new();
        let mut dropped: Vec<LocalId> = Vec::new();
        let ps: &[Pattern] = match &a.pattern.kind {
            PatKind::Tuple(ps) => ps,
            _ => &[],
        };
        for (k, t) in parts.iter().enumerate() {
            let Some(t) = *t else {
                continue;
            };
            let done = !live.contains(&t);
            let Some(p) = ps.get(k) else {
                if done {
                    dropped.push(t);
                }
                continue;
            };
            let mut names: Vec<LocalId> = Vec::new();
            p.binds(&mut names);
            names.retain(|b| !fresh_bound.contains(b) && self.is_counted(*b));
            if done && !names.is_empty() && self.apart(p) {
                let at = u32::try_from(k).unwrap_or(u32::MAX);
                self.parts_apart.push((bid, at, self.boxed));
                dropped.extend(names.iter().filter(|b| !live.contains(b)));
            } else {
                retained.extend(names.iter().filter(|b| live.contains(b)));
                if done {
                    dropped.push(t);
                }
            }
        }
        for b in retained {
            self.push(bid, Position::Before, RcOp::IncRef, Target::Local(b));
        }
        for b in dropped {
            self.push(bid, Position::Before, RcOp::DecRef, Target::Local(b));
        }
    }

    /// The elements of a tuple scrutinee, as [`FuncPlan::split`] reads them:
    /// each counted one a local this function owns, names once and reads
    /// nowhere after the match, and `None` for each uncounted one, which
    /// reads none of those locals. Empty where the tuple is anything else,
    /// where no element is counted, where an arm has a guard, names the
    /// whole tuple or gives one element more than four counted names, and
    /// under `sharing`.
    fn split(
        &mut self,
        scrutinee: &Expr,
        arms: &[typed::Arm],
        live: &Live,
    ) -> Vec<Option<LocalId>> {
        let ExprKind::Tuple(elems) = &scrutinee.kind else {
            return Vec::new();
        };
        // At most four counted names per element, as [`Scan::apart`] allows:
        // each name an arm binds is owned, and a long branching body over many
        // owned names balances them in every branch, which is quadratic.
        let mut small = |p: &Pattern| {
            let mut names: Vec<LocalId> = Vec::new();
            p.binds(&mut names);
            names.into_iter().filter(|n| self.is_counted(*n)).count() <= 4
        };
        let shaped = arms.iter().all(|a| {
            a.guard.is_none()
                && match &a.pattern.kind {
                    PatKind::Tuple(ps) => ps.iter().all(&mut small),
                    PatKind::Wild => true,
                    _ => false,
                }
        });
        if self.opts.sharing || !shaped {
            return Vec::new();
        }
        let mut parts: Vec<Option<LocalId>> = Vec::with_capacity(elems.len());
        let mut read: Vec<LocalId> = Vec::new();
        for e in elems {
            if !self.counted_ty(&e.ty.clone()) {
                collect_locals(e, &mut read);
                parts.push(None);
                continue;
            }
            match &e.kind {
                ExprKind::Local(l)
                    if self.owned.contains(l)
                        && !live.contains(l)
                        && !parts.contains(&Some(*l)) =>
                {
                    parts.push(Some(*l));
                }
                _ => return Vec::new(),
            }
        }
        if parts.iter().all(Option::is_none) || read.iter().any(|l| parts.contains(&Some(*l))) {
            return Vec::new();
        }
        parts
    }

    /// Whether `body` hands `r` on, or a counted piece of it: to a parameter
    /// that owns it, as an update's base, to a `let`, or across a jump. Held,
    /// `r` would reach whatever writes through it with a second count.
    fn takes(&mut self, body: &Expr, r: LocalId) -> bool {
        let mut hit = false;
        let own = self.ownership;
        let params = self.self_params;
        let counted = &mut *self.counted;
        let mut piece = |e: &Expr| {
            field_root(e) == Some(r)
                && (matches!(e.kind, ExprKind::Local(_)) || counted.counted(&e.ty) == Answer::Yes)
        };
        typed::walk(body, &mut |e| {
            let owned =
                |row: &[ir::Ownership], args: &[Expr], piece: &mut dyn FnMut(&Expr) -> bool| {
                    args.iter().enumerate().any(|(k, a)| {
                        row.get(k).copied().unwrap_or(ir::Ownership::Own) == ir::Ownership::Own
                            && piece(a)
                    })
                };
            hit |= match &e.kind {
                ExprKind::CallFunc { func, args } => owned(own.get(*func), args, &mut piece),
                ExprKind::Continue { func, args, .. } => {
                    let row = func.map_or(params, |g| own.get(g).as_slice());
                    owned(row, args, &mut piece)
                }
                ExprKind::StructUpdate { base, .. } => piece(base),
                ExprKind::Block { stmts, .. } => stmts
                    .iter()
                    .any(|st| matches!(st, Stmt::Let { value, .. } if piece(value))),
                _ => false,
            };
        });
        hit
    }

    /// Whether an arm with pattern `p` takes its scrutinee apart. Not past a
    /// few names: each is released on every path out of the arm that is done
    /// with it, so a wide pattern over a long `else if` chain grew the code
    /// quadratically where one release of the whole value did.
    fn apart(&mut self, p: &Pattern) -> bool {
        let mut names: Vec<LocalId> = Vec::new();
        p.binds(&mut names);
        names.retain(|n| self.is_counted(*n));
        self.boxed = false;
        names.len() <= 4 && self.takes_apart(p)
    }

    /// Whether `p` gives every counted value under it exactly one name, read
    /// straight out of the scrutinee's own value: what [`Scan::arm`] needs to
    /// take a scrutinee apart instead of releasing it.
    ///
    /// A position with no name holds nothing counted. A boxed field of a
    /// variant is a block of its own: its name takes the block's count and
    /// `lower` moves the value out of it ([`FuncPlan::unboxes`]), so it needs
    /// a name of its own, or a variant pattern that takes the moved value
    /// apart in turn. A boxed struct field, or one under `sharing`, is
    /// left to the scrutinee's release. An array pattern reads elements out
    /// of a list's block, and an alternative names what one side matched and
    /// not the other's.
    fn takes_apart(&mut self, p: &Pattern) -> bool {
        match &p.kind {
            PatKind::Bind { sub: None, .. } => true,
            PatKind::Bind { sub: Some(s), .. } => !binds_something(s),
            PatKind::Tuple(ps) => ps.iter().all(|q| self.takes_apart(q)),
            PatKind::Variant { .. } if self.counted.is_pointer_niche(&p.ty) => false,
            PatKind::Variant { fields, .. } if !self.opts.sharing => fields.iter().all(|f| {
                if self.counted.boxes(&p.ty, &f.pattern.ty) {
                    self.boxed = true;
                    matches!(
                        f.pattern.kind,
                        PatKind::Bind { .. } | PatKind::Variant { .. }
                    ) && self.takes_apart(&f.pattern)
                } else {
                    self.takes_apart(&f.pattern)
                }
            }),
            PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => fields
                .iter()
                .all(|f| !self.counted.boxes(&p.ty, &f.pattern.ty) && self.takes_apart(&f.pattern)),
            PatKind::Array { .. } | PatKind::Or(_) | PatKind::Error => false,
            _ => self.counted.counted(&p.ty) == Answer::No,
        }
    }

    /// `&&` and `||`: the right operand may not run at all, so a local
    /// whose last use is inside it is kept alive across the whole expression
    /// and dropped after it. One extra pair of operations on the taken path,
    /// and a correct count on the skipped one.
    fn short_circuit(&mut self, id: NodeId, lhs: &Expr, rhs: &Expr, live: &mut Live) {
        let rid = self.child(id, 1);
        // Which owned locals die inside the operand — [`Scan::names_in`], not a
        // scan. The right operand used to be scanned **twice**: once as a probe
        // whose sites were thrown away, and once in the liveness that keeping
        // the probe's answer alive produces. A probe re-entered `expr`, which
        // re-entered `short_circuit` for a nested `&&`, so a chain of *n* of
        // them cost 2ⁿ scans — `middle/derives.rs`'s `eq_fields` builds exactly
        // that chain, right-nested, one link per field, and it is why
        // `proto/binary.buri` took minutes to compile.
        //
        // The probe answered one question and its whole answer is `deferred`
        // below: `(probe \ live) ∩ owned`. A local is in `probe` and not in
        // `live` exactly when the operand *names* it and does not bind it
        // itself, which is a syntactic property of the subtree and needs no
        // liveness at all — see [`Scan::names_in`] for why the two agree.
        //
        // **A link of a chain defers nothing.** Scanned straight off the link
        // above it, its live set is that link's `kept`, which already holds
        // every owned name its operand has, since those are names of the
        // link above's operand too. So only the head of a chain asks, and a
        // chain of `n` links costs one walk of it rather than `n`.
        //
        // **Nor does anything else read more than it has to.** Where the
        // function owns fewer locals than the operand has nodes, each owned
        // local is asked about instead ([`Scan::names`]). A derived `==` over a
        // wide variant is a chain of runs, each behind a `match`, so the chain
        // above does not apply and every run's head would walk the rest.
        let link = self.chain_link.take() == Some(id);
        let mut deferred: Vec<LocalId> = if link {
            Vec::new()
        } else if self.owned.len() < self.size(rid) as usize {
            let mut named: Vec<LocalId> =
                self.owned.iter().filter(|l| self.names(rid, *l)).collect();
            named.sort_by_key(|l| l.index());
            named
        } else {
            self.names_in(rhs, rid)
        };
        deferred.retain(|l| !live.contains(l) && self.owned.contains(l));
        for l in &deferred {
            self.enliven(live, *l);
        }
        if matches!(rhs.kind, ExprKind::And { .. } | ExprKind::Or { .. }) {
            self.chain_link = Some(rid);
        }
        // **A right operand that always jumps forgets what is live after the
        // whole expression**, because a `Continue` scans against an empty
        // liveness. The left operand still falls through to that point when
        // it decides the answer, so it is scanned against both sets — and a
        // local the jump does not carry is released on its way in, as
        // [`Scan::balance`] releases one at a jumping arm's entry. Without
        // this, `a && (b || self(..))` let `b` release a string it read while
        // the `&&` above still owed it a drop (#303).
        //
        // Only owned locals are asked about. A tail position's liveness starts
        // empty at the end of the function, and what an enclosing construct
        // adds to it on the way here is a drop it deferred, which is owned.
        let after: Vec<LocalId> = if self.jumps_within(rid) {
            live.iter().filter(|l| self.owned.contains(l)).collect()
        } else {
            Vec::new()
        };
        // A jump in the right operand is one path of two: the left one
        // falls through, so the whole expression never diverges.
        let diverged = std::mem::replace(&mut self.diverged, false);
        self.expr(rhs, rid, live, Mode::Borrow);
        let jumped = self.diverged;
        self.diverged = diverged;
        self.flush(rid);
        if jumped {
            let dead: Vec<LocalId> = after.into_iter().filter(|l| !live.contains(l)).collect();
            for l in &dead {
                self.enliven(live, *l);
            }
            self.drop_on_entry(rid, dead);
        }
        for l in &deferred {
            self.push(id, Position::After, RcOp::DecRef, Target::Local(*l));
        }
        let lid = self.child(id, 0);
        self.expr(lhs, lid, live, Mode::Borrow);
        self.flush(id);
    }

    /// Every local a subtree **names**: mentioned somewhere inside it and not
    /// bound inside it either. Sorted.
    ///
    /// # Why this is the same answer the probe scan gave
    ///
    /// [`Scan::short_circuit`] wants `(probe \ live) ∩ owned`, where `probe` is
    /// what [`Scan::expr`] answers for the operand against the enclosing
    /// liveness. Every construct's transfer function is one of two shapes:
    /// `live_in = live_out ∪ G` for something that can fall through, and
    /// `live_in = G` for something every path out of which is a `Continue`
    /// (which scans its arguments against an *empty* liveness on purpose). `G`
    /// is the same set either way, so **`probe \ live` is `G \ live`** and the
    /// enclosing liveness never enters the answer. `G` is what this computes:
    ///
    /// * [`ExprKind::Local`] contributes itself; a local the layout classifier does
    ///   not count is filtered out by `owned` at the caller, which only ever
    ///   holds counted locals.
    /// * [`ExprKind::Lambda`] contributes its **captures and not its body**,
    ///   exactly as `expr_at` does — the body does not run here.
    /// * a `let` pattern and a `match` arm's pattern bind inside, and `expr_at`
    ///   removes what they bind from the set on the way out, so this does too.
    ///   Local ids are unique per function, so subtracting them at the end is
    ///   the same as scoping them.
    /// * a `match`'s consumed scrutinee is removed from the arms' union and put
    ///   straight back by the scan of the scrutinee itself (which is the local),
    ///   so it stays named.
    ///
    /// The one shape this would answer more generously than the scan is a
    /// **condition or scrutinee position that diverges** — `if (continue) {…}`
    /// — where `expr_at` throws the branches' sets away because the condition is
    /// scanned last and answers `G_cond` alone. No such tree exists: a condition
    /// and a scrutinee are not tail positions, so `tail_calls` never puts a
    /// `Continue` in one. A right operand *is* a tail position, and that case is
    /// covered: `expr(lhs, G_rhs)` still keeps `G_rhs`.
    ///
    /// # Why a chain asks once
    ///
    /// The chains this exists for are right-nested (`middle/derives.rs`'s
    /// `eq_fields` says so in its own doc comment), so asking each link about
    /// the whole tail below it is quadratic, and so was caching each link's
    /// answer, because each answer copies the one below it. Only a chain's head
    /// asks ([`Scan::short_circuit`] says why), and the walk goes down the
    /// whole chain once.
    fn names_in(&mut self, e: &Expr, id: NodeId) -> Vec<LocalId> {
        let mut names: HashSet<LocalId> = HashSet::default();
        let mut bound: Vec<LocalId> = Vec::new();
        self.collect_names(e, id, &mut names, &mut bound);
        for b in &bound {
            names.remove(b);
        }
        let mut out: Vec<LocalId> = names.into_iter().collect();
        out.sort_by_key(|l| l.index());
        out
    }

    /// Whether the subtree at `id` names `l` and does not bind it:
    /// [`Scan::names_in`]'s answer about one local, off the index.
    ///
    /// A place counts when it is in the subtree and not in the body of a
    /// lambda the subtree holds, which is where `names_in` does not walk: the
    /// lambda it is inside, if any, starts before the subtree does.
    fn names(&self, id: NodeId, l: LocalId) -> bool {
        let start = id.0;
        let end = start.saturating_add(self.size(id));
        let counts = |(p, lambda): (u32, Option<u32>)| {
            p >= start && p < end && lambda.is_none_or(|f| f < start)
        };
        if self.binders.get(l).is_some_and(counts) {
            return false;
        }
        self.mentions
            .of(l, start)
            .take_while(|(p, _)| *p < end)
            .any(counts)
    }

    /// [`Scan::names_in`]'s walk. It descends exactly where [`Scan::expr_at`]
    /// descends, which is where [`kids`] goes except into a lambda's body.
    fn collect_names(
        &mut self,
        e: &Expr,
        id: NodeId,
        names: &mut HashSet<LocalId>,
        bound: &mut Vec<LocalId>,
    ) {
        match &e.kind {
            ExprKind::Local(l) => {
                names.insert(*l);
                return;
            }
            // The environment is the captures; the body is a scope of its own
            // and `expr_at` does not scan it here either.
            ExprKind::Lambda { captures, .. } => {
                names.extend(captures.iter().copied());
                return;
            }
            ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let Stmt::Let { pattern, .. } = s {
                        pattern.binds(bound);
                    }
                }
            }
            ExprKind::Match { arms, .. } => {
                for a in arms {
                    a.pattern.binds(bound);
                }
            }
            _ => {}
        }
        for (k, kid) in kids(e).into_iter().enumerate() {
            let kid_id = self.child(id, k);
            self.collect_names(kid, kid_id, names, bound);
        }
    }

    /// The default: every child is evaluated, left to right, and each takes
    /// what the construct's own convention says.
    ///
    /// # The one thing right-to-left scanning gets wrong on its own
    ///
    /// "A child's live-after is everything to its right" is the rule, and it
    /// makes the *rightmost* mention of a local its last use. That is right for
    /// a local whose value is a register, and wrong for a **borrowed local
    /// handed to the construct directly**.
    ///
    /// `f(s, g(s))` is the shape, and a `Str` is what makes it bite. The first
    /// argument is `s` itself: the construct is holding three words copied out
    /// of `s`, with no count of their own, and it goes on holding them while
    /// `g(s)` runs and until `f` is called. But the rightmost mention of `s` is
    /// inside `g`, so a drop placed after *that* frees the block those three
    /// words point into, before `f` ever reads them. `"${s} ${x} ${s.len()}"`
    /// is the same shape — a template is a `str.concat` chain over holes that
    /// are all evaluated first (`lower::template`) — and it was a wrong answer
    /// rather than a crash, because the freed block is usually handed straight
    /// back by `malloc` to the next allocation in the same expression.
    ///
    /// So a bare `Local` child under a borrowing convention is **kept alive
    /// across its siblings** and dropped by this construct instead. That is the
    /// same deferral [`Scan::short_circuit`] makes for the same reason, and one
    /// extra pair of operations is what it costs on the path where the local
    /// really did die inside a sibling.
    ///
    /// **A projection of a local is the same alias one step down**, which is
    /// what [`borrowed_root`] answers: `f(p.b, g(p))` holds two words copied
    /// out of `p`'s block while `g(p)` runs, so `p` is what has to be kept, not
    /// `p.b`, which has no count of its own to keep.
    ///
    /// An *owning* child needs nothing: it increfs what it takes (a
    /// construction's field, an owned parameter), so the alias it holds carries
    /// a count and cannot be freed underneath it.
    fn children(&mut self, e: &Expr, id: NodeId, live: &mut Live) {
        self.children_then(e, id, live, true);
    }

    /// [`Scan::children`], leaving the drops of the names it held open
    /// pending where `flush` is false, for the parent that reads what the
    /// construct answers out of them ([`Scan::lent_call`]).
    fn children_then(&mut self, e: &Expr, id: NodeId, live: &mut Live, flush: bool) {
        let kids = kids(e);
        let modes = child_modes(e, self.ownership);
        let mut kept: Vec<LocalId> = Vec::new();
        for (k, kid) in kids.iter().enumerate() {
            if modes.get(k) != Mode::Borrow {
                continue;
            }
            // A projection that reads no reference out of its base does not
            // hold the base open either. [`Scan::no_reference_path`], and its
            // native twin [`Scan::inline_read`].
            if self.no_reference_path(kid).is_some() || self.inline_read(kid) {
                continue;
            }
            let Some(l) = borrowed_root(kid, self.lends) else {
                continue;
            };
            if self.is_counted(l)
                && self.owned.contains(&l)
                && !live.contains(&l)
                && !kept.contains(&l)
            {
                kept.push(l);
            }
        }
        kept.sort_by_key(|l| l.index());
        let handed = self.handed_over(&kids, id, modes, live, &kept);
        for l in kept.iter().chain(handed.iter().map(|(_, l)| l)) {
            self.enliven(live, *l);
        }
        // Right to left: a child's "live after" is everything the children to
        // its right go on to use, plus whatever `kept` is holding open, plus
        // what `handed` gives the construct once those children are done.
        for (k, kid) in kids.iter().enumerate().rev() {
            let kid_id = self.child(id, k);
            let m = modes.get(k);
            if let Some((_, l)) = handed.iter().find(|(at, _)| *at == k) {
                live.remove(l);
            }
            // A counted compound child is owned, not borrowed: an arm may
            // answer an alias of a local, and a borrowed scan drops that local
            // inside the arm, before this construct reads the value.
            if m == Mode::Borrow && compound(kid) && self.counted_ty(&kid.ty.clone()) {
                self.expr(kid, kid_id, live, Mode::Own);
                self.push(id, Position::After, RcOp::DecRef, Target::Node(kid_id));
                continue;
            }
            // A field a dying update moves out of its base, lent to this
            // construct: it takes the base's count for the field and gives it
            // back once the construct is done, rather than leaving the base
            // holding it until the update is built. Held there, the field
            // stood at two for `acc.items.push(ctx, a).push(ctx, b)`, whose
            // first push grew it in place, so the second copied it.
            if m == Mode::Borrow {
                if let ExprKind::Field { base, .. } = &kid.kind {
                    if self.movable(kid, base).is_some() {
                        self.expr(kid, kid_id, live, Mode::Own);
                        self.push(id, Position::After, RcOp::DecRef, Target::Node(kid_id));
                        continue;
                    }
                }
            }
            self.expr(kid, kid_id, live, m);
            if m == Mode::Borrow {
                self.drop_temporary(kid, kid_id, id);
            }
            if m == Mode::Own {
                self.held_until_taken(id, kid, kid_id);
            }
        }
        for l in kept {
            self.pending.push(l);
        }
        if flush {
            self.flush(id);
        }
    }

    /// A value the construct `id` will take, held while the children to the
    /// right of `kid` run: a `?` among them leaves before the construct takes
    /// it, so the value is released on that path. In `kept(ctx, make(ctx),
    /// positive(x)?)` the list `make` built leaked whenever `positive` failed.
    /// A name is no different: the count it hands over, or the one taken for
    /// it, is the construct's, so `m.insert(ctx, k, r?)` leaked the map, and
    /// `S { ..s, xs: s.xs.push(ctx, x), n: r? }` the pushed list.
    fn held_until_taken(&mut self, id: NodeId, kid: &Expr, kid_id: NodeId) {
        let counted = match kid.kind {
            ExprKind::Local(l) => self.is_counted(l),
            _ => self.counted_ty(&kid.ty.clone()),
        };
        // Pre-order: the siblings to the right fill the rest of `id`'s run.
        let size = |n: NodeId| self.sizes.get(n.0 as usize).copied().unwrap_or(1);
        let (start, end) = (
            kid_id.0.saturating_add(size(kid_id)),
            id.0.saturating_add(size(id)),
        );
        if !counted {
            return;
        }
        let mut k = 0;
        while let Some(&t) = self.tries.get(k) {
            k += 1;
            if t.0 >= start && t.0 < end {
                self.push_escape(t, Target::Node(kid_id));
            }
        }
    }

    /// The `let y = x;` and `let (a, b) = x;` statements of a block — and on
    /// JavaScript `let y = x.f;` — that bind names for `x`, or for pieces of it, while something else holds `x`'s
    /// count, so each name can be held the way a borrowed parameter is: no
    /// count of its own, nothing to release where it dies, and a retain
    /// wherever something takes it.
    ///
    /// `middle::inline` writes this shape for every receiver it pastes in —
    /// `acc.last()` becomes `{ let self = acc; … }` — and taking a count there
    /// made `acc` look shared while the pasted body ran. On JavaScript that
    /// mark is sticky, so the push that followed copied the whole list.
    ///
    /// Sound for the reason a borrowed parameter is, in either of two cases:
    ///
    ///  * **`x` is live after the whole block**, so the count it holds is
    ///    still held at every use of the names, and no use of `x` inside the
    ///    block can be a last one that gives it away.
    ///  * **`x` holds no count of its own** — a borrowed parameter, or a name
    ///    that is itself one of these. Whoever does hold it holds it for the
    ///    whole of `x`'s scope, and the names live inside that scope. Taking a
    ///    count here instead put a list a step was lent at two while the step
    ///    pushed onto it, so a fold whose step handed its list to a function
    ///    the inliner pasted in, or took its accumulator apart with a `let`,
    ///    copied the list on every push (buri-lang/buri#236, #237).
    ///
    /// Each name found is taken out of [`Scan::owned`], which is what makes
    /// every later question about it answer as it does for a borrowed
    /// parameter.
    fn aliases(&mut self, stmts: &[Stmt], live: &Live) -> Vec<LocalId> {
        let mut out = Vec::new();
        for s in stmts {
            let Stmt::Let { pattern, value, .. } = s else {
                continue;
            };
            let x = match value.kind {
                ExprKind::Local(x) => x,
                // Natively, a projection of a name or a call that lends out
                // of one is words of that name's blocks, so it is held the
                // same way ([`alias_root`]) — but only where that name holds
                // no count of this function's. One it owns may be dying, and
                // then a field it hands on is moved out of it rather than
                // shared: `Cluster { ..c, links: bump(ctx, c.links, k) }`
                // with `bump` pasted in binds `let m = c.links`, and an
                // alias there put the map at two as it was changed.
                _ if !self.opts.sharing => match alias_root(value, self.lends) {
                    Some(x) if !self.owned.contains(&x) => x,
                    _ => continue,
                },
                // On JavaScript, a path of fields and tuple positions: the
                // names are the same objects the path reaches. Not a field a
                // functional update hands on ([`Scan::hands_on`]), which the
                // name would otherwise take with its parent's mark.
                _ => match field_root(value) {
                    Some(x)
                        if !self.handed_on.iter().any(|(r, _)| *r == x)
                            && !self.read_once(x, None) =>
                    {
                        x
                    }
                    _ => continue,
                },
            };
            // On JavaScript the second case is asked only of a parameter or
            // a `let`'s name ([`Scan::plain`]): a `match` arm's name may not
            // be owned yet when its arm's blocks are scanned.
            let lent = if self.opts.sharing {
                live.contains(&x) || (!self.owned.contains(&x) && self.plain.contains(&x))
            } else {
                live.contains(&x) || !self.owned.contains(&x)
            };
            if !lent || !self.is_counted(x) {
                continue;
            }
            let mut bound: Vec<LocalId> = Vec::new();
            pattern.binds(&mut bound);
            for y in bound {
                if self.is_counted(y) {
                    self.owned.remove(&y);
                    out.push(y);
                }
            }
        }
        out
    }

    /// The owned locals an owning child hands to the construct even though a
    /// child to its right still reads them, as `(child, local)` pairs.
    ///
    /// `f(xs, g(xs))` with `f` owning its first parameter is the shape, and
    /// `acc.push(c, x + acc.last()...)` is where it costs: scanned right to
    /// left, the read inside `g` is the last mention of `xs`, so the owning
    /// child is not a last use and takes a second count — a retain natively, a
    /// sharing mark on JavaScript, where the push then copies the whole list.
    /// A fold growing a list that way was quadratic.
    ///
    /// But nothing reads `xs` after `f` takes it. The children run left to
    /// right and are all done before the call, so the reads on the right
    /// happen while this function still holds its count. Scanning them with
    /// `xs` live (so none of them drops it, and any of them that takes it
    /// takes a count of its own) and the owning child as the last use (so it
    /// hands the function's own count over) is the same program without the
    /// second count.
    ///
    /// The conditions are what make that sound:
    ///
    ///  * **The child is the bare local**, owned here and not live after the
    ///    construct, so its count is this function's to give.
    ///  * **Every other child that names it is to its right**, so it runs
    ///    before the call and after the local was read.
    ///  * **Each of those children's values is uncounted.** A child's value is
    ///    what the call receives beside the list; an uncounted one holds no
    ///    reference, so no element read out of the list reaches the call
    ///    through it. On JavaScript an element read out of a list carries no
    ///    mark of its own, so this is the condition that keeps it from landing
    ///    in the list a second time unshared.
    ///  * **It is not one [`Scan::children`] keeps open**, because that drop
    ///    belongs to the construct and this count no longer does.
    fn handed_over(
        &mut self,
        kids: &[&Expr],
        id: NodeId,
        modes: Modes,
        live: &Live,
        kept: &[LocalId],
    ) -> Vec<(usize, LocalId)> {
        let mut out = Vec::new();
        for (k, kid) in kids.iter().enumerate() {
            if modes.get(k) != Mode::Own {
                continue;
            }
            let ExprKind::Local(l) = kid.kind else {
                continue;
            };
            if !self.is_counted(l) || !self.owned.contains(&l) || live.contains(&l) {
                continue;
            }
            if kept.contains(&l) {
                continue;
            }
            let mut read_after = false;
            let mut sound = true;
            for (j, other) in kids.iter().enumerate() {
                if j == k {
                    continue;
                }
                let other_id = self.child(id, j);
                if !self.names(other_id, l) {
                    continue;
                }
                if j < k || self.counted_ty(&other.ty.clone()) {
                    sound = false;
                    break;
                }
                read_after = true;
            }
            if sound && read_after {
                out.push((k, l));
            }
        }
        out
    }

    /// A fresh counted value passed to something that only borrows it has
    /// nobody left to drop it. `f(g(x))` where `f` borrows is the shape: what
    /// `g` returned is dropped after `f` returns, and it is named by the node
    /// that produced it because it has no binding.
    fn drop_temporary(&mut self, kid: &Expr, kid_id: NodeId, at: NodeId) {
        if !fresh(kid, self.lends) {
            return;
        }
        if self.counted_ty(&kid.ty.clone()) {
            self.push(at, Position::After, RcOp::DecRef, Target::Node(kid_id));
        }
    }
}

/// The buffers one worker's scans reuse from one function to the next. Most
/// bodies are small, and a fresh allocation for each of these cost more than
/// the scan of such a body. Each is empty between scans; only its room carries
/// over. None of them is a set whose order the plan reads.
#[derive(Default)]
struct Scratch {
    sizes: Dense<Pre, u32>,
    jumps_before: Vec<u32>,
    named: Vec<(LocalId, (u32, Option<u32>))>,
    binders: Dense<LocalId, Option<(u32, Option<u32>)>>,
    let_bound: Vec<LocalId>,
    bound: Vec<LocalId>,
    addresses: Vec<usize>,
    lambdas: Vec<u32>,
    places: Vec<(u32, Option<u32>)>,
    starts: Vec<u32>,
    child_at: Vec<u32>,
    child_ids: Vec<u32>,
    local_counted: Dense<LocalId, Option<bool>>,
    owned: LocalSet,
    used: LocalSet,
    plain: LocalSet,
    escaped: HashSet<(NodeId, Target)>,
    pending: Vec<LocalId>,
    jumps: Vec<(NodeId, Position)>,
    tries: Vec<NodeId>,
    held: Vec<LocalId>,
}

impl Scratch {
    /// Empties every buffer a scan handed back.
    fn empty(&mut self) {
        self.sizes.refill(0, 0);
        self.jumps_before.clear();
        self.let_bound.clear();
        self.addresses.clear();
        self.child_at.clear();
        self.child_ids.clear();
        if !self.escaped.is_empty() {
            self.escaped.clear();
        }
        self.pending.clear();
        self.jumps.clear();
        self.tries.clear();
        self.held.clear();
    }
}

/// What [`scan_func`] reads about a body before it scans it, from one walk.
struct BodyIndex {
    /// [`subtree_sizes`].
    sizes: Dense<Pre, u32>,
    /// A 1 just past every `Continue`, by pre-order id; [`scan_func`] sums it.
    jumps_before: Vec<u32>,
    /// Where each local is named and bound, for [`Scan::names`]: every `Local`
    /// and every lambda's captures, at their node, and every `let` and `match`
    /// pattern's names, at the binding node, each with the innermost lambda
    /// whose body it is in. By local.
    mentions: Mentions,
    binders: Dense<LocalId, Option<(u32, Option<u32>)>>,
    /// What every `let` binds, in walk order.
    let_bound: Vec<LocalId>,
    /// Each node's address, in pre-order.
    addresses: Vec<usize>,
    /// Each field read straight out of a local, as many times as it is read,
    /// in order. `sharing` only.
    field_reads: Vec<(LocalId, FieldId)>,
}

/// Where each local is named, by local, each local's places in pre-order:
/// one array for the whole body rather than one per local.
struct Mentions {
    /// The places, local by local.
    places: Vec<(u32, Option<u32>)>,
    /// Where each local's places start in [`Mentions::places`], by local
    /// index, and one past the end.
    starts: Vec<u32>,
}

impl Mentions {
    /// Every place in `named`, which is in pre-order, filed by local: a
    /// counting sort, so each local's places stay in pre-order.
    #[expect(
        clippy::indexing_slicing,
        reason = "every named local is below `locals`, and each local's run of `places` holds exactly its count"
    )]
    fn file(
        named: &[(LocalId, (u32, Option<u32>))],
        locals: usize,
        mut places: Vec<(u32, Option<u32>)>,
        mut starts: Vec<u32>,
    ) -> Mentions {
        starts.clear();
        starts.resize(locals.saturating_add(1), 0);
        for (l, _) in named {
            starts[l.index() + 1] += 1;
        }
        let mut running = 0;
        for n in &mut starts {
            running += *n;
            *n = running;
        }
        // Each local's run is filled from its start; `next` walks it.
        let mut next = starts.clone();
        places.clear();
        places.resize(named.len(), (0, None));
        for (l, at) in named {
            let slot = &mut next[l.index()];
            places[*slot as usize] = *at;
            *slot += 1;
        }
        Mentions { places, starts }
    }

    /// Where `l` is named from pre-order id `start` on, in pre-order.
    fn of(&self, l: LocalId, start: u32) -> impl Iterator<Item = (u32, Option<u32>)> + '_ {
        let from = self.starts.get(l.index()).copied().unwrap_or(0) as usize;
        let to = self
            .starts
            .get(l.index().saturating_add(1))
            .copied()
            .unwrap_or(0) as usize;
        let mine = self.places.get(from..to).unwrap_or_default();
        let first = mine.partition_point(|(p, _)| *p < start);
        mine.get(first..).unwrap_or_default().iter().copied()
    }
}

/// [`BodyIndex`] as its walk fills it.
struct Indexing {
    sizes: Dense<Pre, u32>,
    jumps_before: Vec<u32>,
    /// Each place a local is named, in pre-order, for [`Mentions::file`].
    named: Vec<(LocalId, (u32, Option<u32>))>,
    binders: Dense<LocalId, Option<(u32, Option<u32>)>>,
    let_bound: Vec<LocalId>,
    /// What one pattern binds, reused from one pattern to the next.
    bound: Vec<LocalId>,
    addresses: Vec<usize>,
    /// Whether to fill [`Indexing::field_reads`].
    sharing: bool,
    field_reads: Vec<(LocalId, FieldId)>,
}

impl BodyIndex {
    /// The index of `body`, in buffers taken from `scratch`, which
    /// [`Scratch::empty`] hands back emptied.
    fn of(body: &Expr, locals: &typed::Locals, scratch: &mut Scratch, sharing: bool) -> BodyIndex {
        let mut binders = std::mem::take(&mut scratch.binders);
        binders.refill(locals.len(), None);
        let mut jumps_before = std::mem::take(&mut scratch.jumps_before);
        // Nothing is before the first node; each node's row follows.
        jumps_before.push(0);
        let mut ix = Indexing {
            sizes: std::mem::take(&mut scratch.sizes),
            jumps_before,
            named: std::mem::take(&mut scratch.named),
            binders,
            let_bound: std::mem::take(&mut scratch.let_bound),
            bound: std::mem::take(&mut scratch.bound),
            addresses: std::mem::take(&mut scratch.addresses),
            sharing,
            field_reads: Vec::new(),
        };
        let room = ix.addresses.capacity();
        // The lambdas around the node being visited, innermost last.
        let mut lambdas = std::mem::take(&mut scratch.lambdas);
        ix.go(body, &mut lambdas);
        grown(ix.addresses.capacity() > room);
        let mentions = Mentions::file(
            &ix.named,
            locals.len(),
            std::mem::take(&mut scratch.places),
            std::mem::take(&mut scratch.starts),
        );
        scratch.lambdas = lambdas;
        scratch.named = ix.named;
        scratch.named.clear();
        scratch.bound = ix.bound;
        ix.field_reads.sort_unstable();
        BodyIndex {
            sizes: ix.sizes,
            jumps_before: ix.jumps_before,
            mentions,
            binders: ix.binders,
            let_bound: ix.let_bound,
            addresses: ix.addresses,
            field_reads: ix.field_reads,
        }
    }
}

impl Indexing {
    fn go(&mut self, e: &Expr, lambdas: &mut Vec<u32>) -> u32 {
        let pre = self.sizes.push(0);
        self.addresses.push(std::ptr::from_ref(e).addr());
        let id = pre.id();
        let inside = lambdas.last().copied();
        let mut lambda = false;
        let mut jump = 0;
        match &e.kind {
            ExprKind::Local(l) => self.mention(*l, (id, inside)),
            ExprKind::Lambda { captures, .. } => {
                for c in captures {
                    self.mention(*c, (id, inside));
                }
                lambda = true;
            }
            ExprKind::Block { stmts, .. } => {
                for st in stmts {
                    if let Stmt::Let { pattern, .. } = st {
                        let mut these = std::mem::take(&mut self.bound);
                        these.clear();
                        pattern.binds(&mut these);
                        for b in &these {
                            self.bind(*b, (id, inside));
                        }
                        self.let_bound.extend_from_slice(&these);
                        self.bound = these;
                    }
                }
            }
            ExprKind::Match { arms, .. } => {
                let mut bound = std::mem::take(&mut self.bound);
                bound.clear();
                for a in arms {
                    a.pattern.binds(&mut bound);
                }
                for b in &bound {
                    self.bind(*b, (id, inside));
                }
                self.bound = bound;
            }
            ExprKind::Continue { .. } => jump = 1,
            ExprKind::Field { base, index } if self.sharing => {
                if let ExprKind::Local(r) = base.kind {
                    self.field_reads.push((r, *index));
                }
            }
            _ => {}
        }
        self.jumps_before.push(jump);
        if lambda {
            lambdas.push(id);
        }
        let mut total = 1u32;
        typed::children(e, &mut |k| {
            total = total.saturating_add(self.go(k, lambdas))
        });
        if lambda {
            lambdas.pop();
        }
        *self.sizes.get_mut(pre) = total;
        total
    }

    fn mention(&mut self, l: LocalId, at: (u32, Option<u32>)) {
        self.named.push((l, at));
    }

    fn bind(&mut self, l: LocalId, at: (u32, Option<u32>)) {
        *self.binders.get_mut(l) = Some(at);
    }
}

/// Where the operations that have to happen *before* a back edge go.
///
/// Not the `Continue` node's own `After`: `lower::continue_` sets the jump as
/// the block's terminator and then starts a fresh unreachable block, so an
/// instruction placed after the node would be emitted into a block nothing
/// reaches and dropped with it. The last argument's `After` is the last point
/// that is still in the jumping block and is past every argument's own code; a
/// jump with no arguments has nothing to read, so its `Before` will do.
fn jump_key(id: NodeId, args: &[Expr], scan: &Scan<'_>) -> (NodeId, Position) {
    match args.len() {
        0 => (id, Position::Before),
        n => (scan.child(id, n.saturating_sub(1)), Position::After),
    }
}

/// A block, an `if`, or a `match`: a value that arrives through a tail, whose
/// paths may answer aliases of different locals.
pub fn compound(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Block { .. } | ExprKind::If { .. } | ExprKind::Match { .. }
    )
}

/// The local a borrowed child is an alias of: itself where it is one, and the
/// base of a projection chain, or of a lent `?`, where it is words copied out
/// of one.
///
/// [`Scan::project`] defers the base's drop to the parent; this is the other
/// half of the same invariant, and it is what keeps the base alive across the
/// siblings the parent evaluates after the projection.
/// Whether an expression is a local this function owns and nothing after it
/// reads: the base of a functional update that is taking it over rather than
/// reading beside it.
/// Whether `root` is a local nothing after this point reads.
fn dead_after(root: Option<LocalId>, live: &Live) -> bool {
    root.is_some_and(|r| !live.contains(&r))
}

fn dies_here(e: &Expr, owned: &LocalSet, live: &Live) -> bool {
    match &e.kind {
        ExprKind::Local(l) => owned.contains(l) && !live.contains(l),
        _ => false,
    }
}

/// The fields of `root` a functional update over it **hands on whole**: each
/// is read exactly once, as `root.f`, and is one of the fields the update
/// replaces. `None` when the update reads `root` any other way — whole, or
/// captured by a lambda — because then any field could have a second reader.
///
/// `sharing` asks where a second reference to a list comes into existence, and
/// the update is where `root` stops being read. A field read once and replaced
/// has exactly one reader after it: the one expression that read it. The spread
/// copies only the fields the update does *not* replace, so it is not a second
/// one. Two fields of one record that hold the same list were marked when the
/// list was stored twice, so reading them apart does not hide an alias; and
/// whether `root` itself was shared is still asked at run time, by
/// `$fromShared`.
///
/// `core/buri/ast`'s `prepare` is the shape: `Prep { ..acc, tokens:
/// acc.tokens.push(c, t), docs: acc.docs.push(c, acc.pending), pending: [] }`
/// once per token, where every push copied its whole list because the scan
/// reaching one field saw `acc` still read by the next.
fn handed_on_fields(root: LocalId, updates: &[(FieldId, Expr)]) -> Option<Vec<FieldId>> {
    let read = fields_read(root, updates.iter().map(|(_, value)| value))?;
    let once = |f: &FieldId| read.iter().filter(|r| *r == f).count() == 1;
    Some(
        updates
            .iter()
            .map(|(f, _)| *f)
            .filter(|f| once(f))
            .collect(),
    )
}

/// Every field of `root` that `values` read straight out of it, once per
/// read, or `None` when they read `root` any other way: whole, or captured.
fn fields_read<'e>(
    root: LocalId,
    values: impl IntoIterator<Item = &'e Expr>,
) -> Option<Vec<FieldId>> {
    fn reads(root: LocalId, e: &Expr, out: &mut Vec<FieldId>) -> bool {
        match &e.kind {
            ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) =>
            {
                out.push(*index);
                true
            }
            ExprKind::Local(l) => *l != root,
            ExprKind::Lambda { captures, .. } if captures.contains(&root) => false,
            _ => kids(e).into_iter().all(|k| reads(root, k, out)),
        }
    }
    let mut read = Vec::new();
    for value in values {
        if !reads(root, value, &mut read) {
            return None;
        }
    }
    Some(read)
}

/// The locals a construction is **rebuilt from**: each one this function
/// owns, that nothing after the construction reads, and whose fields its
/// parts read, with the fields they read exactly once.
///
/// [`handed_on_fields`]'s question asked of a literal, which replaces every
/// field. `Graph { to: g.to.push(ctx, a), weight: g.weight.push(ctx, b) }`
/// reads `g.weight` while `g` is still read by `g.to`, and that is no second
/// reference to the list in `g.to`: `g` dies with the literal, and nothing
/// else reads that field. Marked instead, each push copied its whole list,
/// once per step of the loop that grows them.
fn rebuilt_from(parts: &[&Expr], owned: &LocalSet, live: &Live) -> Vec<(LocalId, Vec<FieldId>)> {
    let mut roots: Vec<LocalId> = Vec::new();
    for part in parts {
        typed::walk(part, &mut |e| {
            if let ExprKind::Field { base, .. } = &e.kind {
                if let ExprKind::Local(r) = base.kind {
                    if owned.contains(&r) && !live.contains(&r) && !roots.contains(&r) {
                        roots.push(r);
                    }
                }
            }
        });
    }
    roots
        .into_iter()
        .filter_map(|r| {
            let read = fields_read(r, parts.iter().copied())?;
            let once: Vec<FieldId> = read
                .iter()
                .copied()
                .filter(|f| read.iter().filter(|g| *g == f).count() == 1)
                .collect();
            (!once.is_empty()).then_some((r, once))
        })
        .collect()
}

/// The locals `body` reads every field of, straight out of the local: the
/// ones it takes apart whole, each once, in order.
fn taken_apart(body: &Expr, counted: &mut dyn Counted) -> Vec<LocalId> {
    let mut reads: Vec<(LocalId, FieldId, Ty)> = Vec::new();
    typed::walk(body, &mut |e| {
        if let ExprKind::Field { base, index } | ExprKind::TupleIndex { base, index } = &e.kind {
            if let ExprKind::Local(r) = base.kind {
                reads.push((r, *index, base.ty));
            }
        }
    });
    reads.sort_unstable_by_key(|(r, f, _)| (*r, *f));
    reads.dedup_by_key(|(r, f, _)| (*r, *f));
    let mut out = Vec::new();
    let mut k = 0;
    while let Some(&(r, _, ty)) = reads.get(k) {
        let n = reads.iter().skip(k).take_while(|x| x.0 == r).count();
        if counted.width(&ty) == Some(n) {
            out.push(r);
        }
        k += n;
    }
    out
}

/// Whether `e` hands a read of `root.f` to a call that lends its answer out
/// of it ([`moved_fields`]).
fn lent_out_of(root: LocalId, f: FieldId, e: &Expr, lends: &Dense<FuncIdx, Option<usize>>) -> bool {
    let lent = match &e.kind {
        ExprKind::CallFunc { func, args } => lends
            .get(*func)
            .and_then(|at| args.get(at))
            .is_some_and(|a| reads_of(root, f, a) > 0),
        _ => false,
    };
    lent || kids(e).into_iter().any(|k| lent_out_of(root, f, k, lends))
}

/// One step of [`lent_reads`]'s walk: a read of `root.f`, with the call it is
/// handed to whole or through fields, if any, and whether it is `root.f`
/// itself; or a call, once its arguments have all run.
#[derive(Clone, Copy)]
enum Step {
    Read(*const Expr, Option<usize>, bool),
    Ran(usize),
}

/// The most paths [`steps`] follows through one update's replacements.
const PATHS: usize = 16;

/// The read of `root.f` at the bottom of `e`, a chain of fields and tuple
/// positions over it.
fn chain_over(root: LocalId, f: FieldId, e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) => {
            (*index == f).then_some(e)
        }
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
            chain_over(root, f, base)
        }
        _ => None,
    }
}

/// Every read of `root.f` in `e`.
fn reads_of(root: LocalId, f: FieldId, e: &Expr) -> usize {
    match &e.kind {
        ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) => {
            usize::from(*index == f)
        }
        _ => kids(e).into_iter().map(|k| reads_of(root, f, k)).sum(),
    }
}

/// Walks `e` in evaluation order, adding its steps to each of `paths`. An
/// `if` or a `match` splits every path in two or more, one per branch.
/// `false` where a read of `root.f` is under a guard, a short circuit's right
/// side or a lambda, is projected anywhere but straight into a call, or where
/// the branches make more than [`PATHS`] paths.
fn steps(
    root: LocalId,
    f: FieldId,
    e: &Expr,
    calls: &mut usize,
    paths: &mut Vec<Vec<Step>>,
) -> bool {
    let push = |paths: &mut Vec<Vec<Step>>, step: Step| {
        for path in paths.iter_mut() {
            path.push(step);
        }
    };
    let branches = |branches: &[&Expr], calls: &mut usize, paths: &mut Vec<Vec<Step>>| {
        let start = std::mem::take(paths);
        for b in branches {
            let mut each = start.clone();
            if !steps(root, f, b, calls, &mut each) {
                return false;
            }
            paths.extend(each);
        }
        paths.len() <= PATHS
    };
    match &e.kind {
        ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) => {
            if *index == f {
                push(paths, Step::Read(std::ptr::from_ref(e), None, true));
            }
            true
        }
        _ if chain_over(root, f, e).is_some() => false,
        // A branch that never reads the field adds nothing to any path.
        ExprKind::If { .. } | ExprKind::Match { .. } if reads_of(root, f, e) == 0 => true,
        ExprKind::If { cond, then, else_ } => {
            steps(root, f, cond, calls, paths) && branches(&[then, else_], calls, paths)
        }
        ExprKind::Match { scrutinee, arms } => {
            let guarded = arms
                .iter()
                .any(|a| a.guard.as_ref().is_some_and(|g| reads_of(root, f, g) > 0));
            let bodies: Vec<&Expr> = arms.iter().map(|a| &a.body).collect();
            !guarded && steps(root, f, scrutinee, calls, paths) && branches(&bodies, calls, paths)
        }
        ExprKind::And { .. } | ExprKind::Or { .. } | ExprKind::Lambda { .. } => {
            reads_of(root, f, e) == 0
        }
        ExprKind::CallFunc { args, .. } => {
            let call = *calls;
            *calls += 1;
            for a in args {
                match chain_over(root, f, a) {
                    Some(r) => push(
                        paths,
                        Step::Read(std::ptr::from_ref(r), Some(call), std::ptr::eq(r, a)),
                    ),
                    None if !steps(root, f, a, calls, paths) => return false,
                    None => {}
                }
            }
            push(paths, Step::Ran(call));
            true
        }
        _ => kids(e).into_iter().all(|k| steps(root, f, k, calls, paths)),
    }
}

/// The reads of `root.f` in `values` that only **lend** the field, when on
/// every path one other read takes it: each hands the field, or a field of
/// it, to a call that has returned before whoever took the field can write to
/// it. `None` where the reads are not that shape.
///
/// The read that takes it is `root.f` itself, and is the one that finishes
/// last on its path: at once for a `let`, once its call runs for an argument.
/// Both of
///
/// ```buri
/// S { ..s, m: s.m.insert(ctx, k, s.m.get(k).withDefault(0) + 1) }
/// S { ..s, m: { let n = s.m.get(k); s.m.insert(ctx, k, n) } }
/// ```
///
/// are that, and so is what inlining `get` and `insert` makes of them. A
/// call's arguments are lent to it, so the `get` is done with the map before
/// the `insert` gets it, and the insert finds the map at `rc == 1`.
///
/// Each branch of an `if` or a `match` is a path of its own, so an arm may
/// lend and then take the field while another only takes it:
///
/// ```buri
/// N { ..n, store: match (op) {
///     .Put { key } => n.store.insert(ctx, key, n.store.get(key).withDefault(0) + 1),
///     .Delete { key } => n.store.remove(ctx, key),
/// } }
/// ```
fn lent_reads(root: LocalId, f: FieldId, values: &[&Expr]) -> Option<Vec<*const Expr>> {
    let mut paths = vec![Vec::new()];
    let mut calls = 0;
    for v in values {
        if !steps(root, f, v, &mut calls, &mut paths) {
            return None;
        }
    }
    let mut takers = Vec::new();
    let mut lent = Vec::new();
    for out in &paths {
        // Where a read is done with: at once, or when its call runs.
        let done = |at: usize, call: Option<usize>| match call {
            Some(c) => out
                .iter()
                .position(|s| matches!(s, Step::Ran(r) if *r == c))
                .unwrap_or(at),
            None => at,
        };
        let mut reads = Vec::new();
        for (at, s) in out.iter().enumerate() {
            if let Step::Read(e, call, whole) = s {
                reads.push((*e, *call, *whole, done(at, *call)));
            }
        }
        let last = reads.iter().map(|r| r.3).max()?;
        let mut last_done = reads.iter().filter(|r| r.3 == last);
        let (Some(taker), None) = (last_done.next(), last_done.next()) else {
            return None;
        };
        if !taker.2 {
            return None;
        }
        takers.push(taker.0);
        for r in reads.iter().filter(|r| !std::ptr::eq(r.0, taker.0)) {
            lent.push(r.1.map(|_| r.0)?);
        }
    }
    // A read the paths share either lends on every one of them or takes.
    if lent.iter().any(|l| takers.contains(l)) {
        return None;
    }
    lent.sort_unstable();
    lent.dedup();
    Some(lent)
}

/// The fields of a dying `root` a native functional update may **move** out of
/// it rather than count again: fields the update replaces, with `root` never
/// read whole or captured ([`handed_on_fields`] answers `None` then), each read
/// as `root.f` exactly once on every path to the struct the update builds.
///
/// That is what makes skipping both halves of the pair sound. `lower` releases
/// a replaced field's old value after the struct is built; a move hands that
/// release to whoever took the field instead, so the read must happen on every
/// path that reaches the release, and no path that skips the release may have
/// happened after it. So:
///
///  * **once on every path**, not once in the text. Both arms of an `if` or a
///    `match` may read the field, `items: if (c) { put(ctx, acc.items, a) }
///    else { put(ctx, acc.items, b) }`, because exactly one of them runs. An
///    arm that does not read it, a guard or a short circuit's right side that
///    does, or a read twice on one path is not a move: on the path that skips
///    the read nobody would release the old value; and
///  * **taken before every `?` in the replacements**, on every path. The
///    escape releases the base ([`Scan::update_dying`]) without the moved
///    fields, which whoever took them now holds, so a `?` that could run
///    before a field was taken would leave that field unreleased.
///
/// A read that only lends the field to a call inside a later argument of the
/// call that takes it doesn't count ([`lent_reads`]):
///
/// ```buri
/// Cluster { ..c, counts: c.counts.insert(ctx, what, c.counts.get(what).withDefault(0) + 1) }
/// ```
///
/// `get` has finished before `insert` runs, so the field moves and the insert
/// writes in place, as it does when the `get` is a `let` before the update.
///
/// A field read into a call that lends its answer ([`infer_lent`]) stays: the
/// answer is words of the field, and whoever reads it may come after the
/// call that takes the field.
fn moved_fields(
    root: LocalId,
    updates: &[(FieldId, Expr)],
    lends: &Dense<FuncIdx, Option<usize>>,
) -> (Vec<FieldId>, Vec<*const Expr>) {
    /// How many times `e` reads `root.f` on every path through it, or `None`
    /// where two paths read it a different number of times.
    fn on_every_path(root: LocalId, f: FieldId, e: &Expr) -> Option<usize> {
        let sum = |es: &[&Expr]| {
            es.iter()
                .try_fold(0, |n, k| on_every_path(root, f, k).map(|m| n + m))
        };
        match &e.kind {
            ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) => {
                Some(usize::from(*index == f))
            }
            ExprKind::If { cond, then, else_ } => {
                let both = on_every_path(root, f, then)?;
                (on_every_path(root, f, else_)? == both)
                    .then_some(on_every_path(root, f, cond)? + both)
            }
            ExprKind::Match { scrutinee, arms } => {
                let mut each = None;
                for arm in arms {
                    if arm
                        .guard
                        .as_ref()
                        .is_some_and(|g| on_every_path(root, f, g) != Some(0))
                    {
                        return None;
                    }
                    let n = on_every_path(root, f, &arm.body)?;
                    if each.is_some_and(|m| m != n) {
                        return None;
                    }
                    each = Some(n);
                }
                Some(on_every_path(root, f, scrutinee)? + each.unwrap_or(0))
            }
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                (on_every_path(root, f, rhs)? == 0).then_some(on_every_path(root, f, lhs)?)
            }
            ExprKind::Lambda { .. } => (sum(&kids(e))? == 0).then_some(0),
            _ => sum(&kids(e)),
        }
    }
    /// Walks `e` in evaluation order with `seen`, the fields read on every
    /// path so far, and narrows `before` to the fields seen at each `?`.
    fn taken(
        root: LocalId,
        lent: &[*const Expr],
        e: &Expr,
        seen: &mut Vec<FieldId>,
        before: &mut Option<Vec<FieldId>>,
    ) {
        match &e.kind {
            // A lent read is always a call's argument or a projection's base,
            // so the walk meets it below, in `held`.
            ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) =>
            {
                seen.push(*index);
            }
            ExprKind::If { cond, then, else_ } => {
                taken(root, lent, cond, seen, before);
                let mut other = seen.clone();
                taken(root, lent, then, seen, before);
                taken(root, lent, else_, &mut other, before);
                seen.retain(|f| other.contains(f));
            }
            ExprKind::Match { scrutinee, arms } => {
                taken(root, lent, scrutinee, seen, before);
                let start = seen.clone();
                let mut all: Option<Vec<FieldId>> = None;
                for arm in arms {
                    let mut path = start.clone();
                    if let Some(g) = &arm.guard {
                        taken(root, lent, g, &mut path, before);
                    }
                    taken(root, lent, &arm.body, &mut path, before);
                    all = Some(match all {
                        Some(a) => a.into_iter().filter(|f| path.contains(f)).collect(),
                        None => path,
                    });
                }
                *seen = all.unwrap_or(start);
            }
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                taken(root, lent, lhs, seen, before);
                taken(root, lent, rhs, &mut seen.clone(), before);
            }
            ExprKind::Try { base, .. } => {
                taken(root, lent, base, seen, before);
                let now = before.take().map_or_else(
                    || seen.clone(),
                    |b| b.into_iter().filter(|f| seen.contains(f)).collect(),
                );
                *before = Some(now);
            }
            // A field is taken by what reads it, once that has run: in
            // `put(ctx, acc.items, gate(i)?)` the `?` can leave before `put`
            // has the field, and the field would be released by nobody.
            _ => {
                let mut held = Vec::new();
                for k in kids(e) {
                    match &k.kind {
                        ExprKind::Field { base, index } if matches!(base.kind, ExprKind::Local(l) if l == root) => {
                            if !lent.contains(&std::ptr::from_ref(k)) {
                                held.push(*index);
                            }
                        }
                        _ => taken(root, lent, k, seen, before),
                    }
                }
                seen.extend(held);
            }
        }
    }
    if handed_on_fields(root, updates).is_none() {
        return (Vec::new(), Vec::new());
    }
    let mut ordered: Vec<&(FieldId, Expr)> = updates.iter().collect();
    ordered.sort_by_key(|(f, _)| *f);
    let values: Vec<&Expr> = ordered.iter().map(|(_, v)| v).collect();
    let mut lent = Vec::new();
    let once: Vec<FieldId> = updates
        .iter()
        .map(|(f, _)| *f)
        .filter(|f| f.index() < 64)
        .filter(|f| !values.iter().any(|v| lent_out_of(root, *f, v, lends)))
        .filter(|f| {
            values
                .iter()
                .try_fold(0, |n, v| on_every_path(root, *f, v).map(|m| n + m))
                == Some(1)
                || lent_reads(root, *f, &values)
                    .map(|l| lent.extend(l))
                    .is_some()
        })
        .collect();
    let mut seen = Vec::new();
    let mut before = None;
    for v in &values {
        taken(root, &lent, v, &mut seen, &mut before);
    }
    let moved = once
        .into_iter()
        .filter(|f| before.as_ref().is_none_or(|b| b.contains(f)))
        .collect();
    (moved, lent)
}

/// `e` without the blocks around it that hold nothing but a tail.
fn tail_of(e: &Expr) -> &Expr {
    match &e.kind {
        ExprKind::Block {
            stmts,
            tail: Some(t),
        } if stmts.is_empty() => tail_of(t),
        _ => e,
    }
}

/// The local a `let`'s value is words of, with no count of its own: a
/// chain of field, tuple index and element reads and calls that lend their
/// answer ([`infer_lent`]) down to a local, seen through blocks with nothing
/// but a tail. [`Scan::aliases`] holds what such a `let` binds the way it
/// holds a borrowed parameter.
fn alias_root(e: &Expr, lends: &Dense<FuncIdx, Option<usize>>) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field { base, .. }
        | ExprKind::TupleIndex { base, .. }
        | ExprKind::Index { base, .. } => alias_root(base, lends),
        ExprKind::CallFunc { func, args } => alias_root(args.get((*lends.get(*func))?)?, lends),
        ExprKind::Block {
            stmts,
            tail: Some(t),
        } if stmts.is_empty() => alias_root(t, lends),
        _ => None,
    }
}

/// The local a **field path** starts at: `s`, `s.a`, `s.a.1`, and nothing that
/// reads a second local on the way.
///
/// [`borrowed_root`]'s narrower twin, for [`Scan::no_reference_path`], which
/// takes a local out of a live set and so has to know that the path named that
/// local and no other. `xs[i]` and `f(x).n` name two.
fn field_root(e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => field_root(base),
        _ => None,
    }
}

/// The local whose blocks the words `e` answers live in, where they are a
/// projection of one: a chain of reads, `?`s and calls that lend their
/// answer ([`infer_lent`]) down to a local.
fn borrowed_root(e: &Expr, lends: &Dense<FuncIdx, Option<usize>>) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field { base, .. }
        | ExprKind::TupleIndex { base, .. }
        | ExprKind::CtxGet { base, .. }
        | ExprKind::Index { base, .. }
        | ExprKind::Try { base, .. } => borrowed_root(base, lends),
        ExprKind::CallFunc { func, args } => borrowed_root(args.get((*lends.get(*func))?)?, lends),
        _ => None,
    }
}

/// Every local from outside a guard expression that the guard names, so a match
/// arm's guard can be held to borrow them rather than consume them (see
/// [`Scan::match_`]). A `Lambda`'s body is not walked: it is a construction over
/// its captures, and the captures are what a guard reaching one already lists.
///
/// **A local the guard binds itself is not one of them.** It lives and dies
/// inside the guard, which releases it at its own last use, so the arm owes it
/// nothing. A guard binds names more often than its source suggests: the
/// inliner pastes a short callee's body in, and that body binds its parameters
/// with `let`. Listing those had the arm release each of them again at its
/// entry — a guard `!seen.has(k)` over an `OrderedMap` freed the map the arm
/// then inserted into.
fn collect_locals(e: &Expr, out: &mut Vec<LocalId>) {
    fn named(e: &Expr, out: &mut Vec<LocalId>, bound: &mut Vec<LocalId>) {
        match &e.kind {
            ExprKind::Local(l) => out.push(*l),
            ExprKind::Lambda { captures, .. } => {
                out.extend(captures.iter().copied());
                return;
            }
            ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let Stmt::Let { pattern, .. } = s {
                        pattern.binds(bound);
                    }
                }
            }
            ExprKind::Match { arms, .. } => {
                for a in arms {
                    a.pattern.binds(bound);
                }
            }
            _ => {}
        }
        for k in kids(e) {
            named(k, out, bound);
        }
    }
    let mut all: Vec<LocalId> = Vec::new();
    let mut bound: Vec<LocalId> = Vec::new();
    named(e, &mut all, &mut bound);
    out.extend(all.into_iter().filter(|l| !bound.contains(l)));
}

/// Whether every tail of `e` is a freshly constructed container literal whose
/// own shell cannot already carry a `$shared` mark.
fn unshared_alloc(e: &Expr) -> bool {
    let mut any = false;
    all_tails(e, &mut |t| {
        any = true;
        matches!(
            t.kind,
            ExprKind::StructLit { .. }
                | ExprKind::StructUpdate { .. }
                | ExprKind::EnumLit { .. }
                | ExprKind::Tuple(_)
                | ExprKind::Array { .. }
                | ExprKind::CtxLit { .. }
                | ExprKind::Closure { .. }
        )
    }) && any
}

/// Whether an expression produces a *new* reference rather than another name
/// for one that already exists.
///
/// Asked of every tail, because `middle::inline` replaces a call with the
/// callee's **body** and a body is a `Block`. `"[${show(ctx, xs)}]"` is the
/// shape: `show` is one call, so the inliner pastes it in, the hole stops being
/// an `ExprKind::CallFunc`, and the string it returns had nobody left to drop it.
/// All of them, so that a branch answering a borrowed alias is not dropped on
/// the strength of a branch beside it that allocates.
///
/// **Every value this answers `true` for is a value somebody has to drop**, and
/// that makes it one half of a pair: [`Scan::projected`] takes a count exactly
/// where this says a temporary was made, and [`Scan::drop_temporary`] releases
/// it exactly where this says so too. [`fresh_leaf`]'s projection case is where
/// the two once disagreed.
pub fn fresh(e: &Expr, lends: &Dense<FuncIdx, Option<usize>>) -> bool {
    let mut any = false;
    all_tails(e, &mut |t| {
        any = true;
        fresh_leaf(t, lends)
    }) && any
}

fn fresh_leaf(e: &Expr, lends: &Dense<FuncIdx, Option<usize>>) -> bool {
    // A projection is an alias, so it is a new reference exactly when its base
    // is a temporary: [`Scan::projected`] increfs the field and releases the
    // base there, and what comes out is an owned reference with no name.
    // `mk().a.b` is the same statement twice, which is why this recurses.
    if let ExprKind::Field { base, .. }
    | ExprKind::TupleIndex { base, .. }
    | ExprKind::CtxGet { base, .. }
    | ExprKind::Index { base, .. } = &e.kind
    {
        // A **tail-shaped** base is the second way a projection ends up
        // holding a count of its own: [`Scan::tail_shaped_base`] promotes a
        // `Block`, an `If` or a `Match` base to [`Mode::Own`], and
        // [`Scan::projected`] then increfs the field and releases the base
        // exactly as it does for a fresh one. So what comes out is an owned
        // reference with no name — a temporary — and saying otherwise here is
        // saying nobody has to drop it.
        //
        // `middle::inline` is what makes it common: a call it pasted in is a
        // `Block`, so `identity(outer()).inner.items` and
        // `held.withDefault(w).octets` are both a projection off a block. The
        // countedness the promotion also asks for is not asked again — a
        // counted field implies a counted aggregate (`join`), so a drop that
        // fires here is a drop of a count the promotion took.
        return fresh(base, lends) || compound(base);
    }
    // `x?` hands back the payload out of the value it was given, and the
    // payload **inherits** that value's count: nothing releases the `Result`
    // shell, because releasing it would release the payload with it. So the
    // question is the projection's exactly — is the operand a temporary? —
    // and where it is, what `?` produces is an owned reference with no name.
    //
    // Saying otherwise is saying nobody has to drop it, and
    // `asArray(v, p)?.foldResultCtx(…)` is the shape that showed it: the list
    // the `?` unwrapped was handed to a borrowing loop and then leaked, once
    // per repeated field of a generated proto JSON decoder. The `let ys = …?;`
    // spelling never leaked, because a binding is a name and a name is what
    // `Scan` releases by.
    //
    // A tail-shaped operand is owned for the projection's reason above.
    if let ExprKind::Try { base, .. } = &e.kind {
        return fresh(base, lends) || compound(base);
    }
    // A call that lends its answer is a projection of the argument it lends
    // out of, and takes a count of its own where that argument is not one
    // of a name ([`Scan::lent_call`]).
    if let ExprKind::CallFunc { func, args } = &e.kind {
        if let Some(at) = *lends.get(*func) {
            return args
                .get(at)
                .is_none_or(|a| borrowed_root(a, lends).is_none());
        }
    }
    matches!(
        e.kind,
        ExprKind::CallFunc { .. }
            | ExprKind::CallValue { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::EnumLit { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Template { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::Closure { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::Str(_)
    )
}

/// What each child of a construct takes.
///
/// A construction and an owning parameter take; a projection, a primitive
/// operation, a condition and a runtime intrinsic read. The intrinsic row is
/// the runtime ABI this module's header states.
pub fn child_modes<'o>(e: &Expr, own: &'o Own) -> Modes<'o> {
    match &e.kind {
        ExprKind::StructLit { .. }
        | ExprKind::EnumLit { .. }
        | ExprKind::Tuple(_)
        | ExprKind::Array { .. }
        | ExprKind::CtxLit { .. }
        | ExprKind::StructUpdate { .. }
        // A closure environment is a construction over what it captured, which
        // is what `middle::closures` turned a `Lambda` into.
        | ExprKind::Closure { .. } => Modes::All(Mode::Own),
        // A code pointer cannot carry a per-callee convention, so an indirect
        // call owns what it is *passed* — and borrows what it is *reached
        // through*.
        //
        // [`kids`] puts the callee first and the arguments after it, so the
        // first mode is the closure value's and the rest are the arguments'.
        // [`ir::Inst::CallIndirect`] is "load `code` and `env`, then
        // `call_indirect`": the environment pointer is handed to the code and
        // neither half of it is released there. What frees an environment is
        // the closure *value*'s own drop — `stencil::glue::Helper::Env`
        // — so an `Own` here was a release
        // nothing performed, and every closure that was ever called leaked its
        // environment.
        //
        // [`collect_consuming`] has always said this: its `CallValue` arm
        // consumes `args` and not `callee`, so ownership inference already
        // treated a parameter that is only *called* as borrowed. The two
        // functions describe one convention and now agree.
        //
        // `Borrow` on the callee is also what puts the drop back on a *fresh*
        // one: `(fn(x) => x + n)(3)`, which `middle::inline` produces whenever
        // it pastes a one-call higher-order function into its caller, is a
        // borrowing child, so [`Scan::drop_temporary`] drops it after the call.
        ExprKind::CallValue { .. } => Modes::Called,
        ExprKind::CallFunc { func, .. } => Modes::Row(own.get(*func)),
        _ => Modes::All(Mode::Borrow),
    }
}

/// [`child_modes`]'s answer: the mode of child `k`, without a list per node.
#[derive(Clone, Copy)]
pub enum Modes<'o> {
    /// Every child takes the same.
    All(Mode),
    /// An indirect call: it borrows the callee and owns the arguments.
    Called,
    /// A direct call: the callee's row, owning past its end.
    Row(&'o [ir::Ownership]),
}

impl Modes<'_> {
    pub fn get(self, k: usize) -> Mode {
        match self {
            Modes::All(m) => m,
            Modes::Called if k == 0 => Mode::Borrow,
            Modes::Called => Mode::Own,
            Modes::Row(row) => match row.get(k) {
                Some(ir::Ownership::Borrow) => Mode::Borrow,
                _ => Mode::Own,
            },
        }
    }
}
