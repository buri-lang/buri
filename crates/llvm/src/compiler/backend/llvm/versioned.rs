//! Loop versioning: a second copy of a loop, entered when one test before it
//! shows that none of the loop's bounds checks can miss, with those checks'
//! miss edges pointing at `unreachable`.
//!
//! The shape is a loop that walks two indices towards each other over a list
//! whose length it never changes, as reversing a prefix does:
//!
//! ```text
//! loop(xs, i, j): if i >= j { done } else { xs[i] ... xs[j] ...; loop(replaced xs, i + 1, j - 1) }
//! ```
//!
//! `lo < hi` holds past the loop's guard. `lo` only ever grows from its start
//! `lo0` and `hi` only ever shrinks from its start `hi0`, so every iteration
//! has `lo0 <= lo < hi <= hi0`. With `0 <= lo0` and `hi0 <= len`, an index
//! `lo` is in bounds; with `hi0 < len`, so is an index `hi`. The list's length
//! is the same in every iteration when each trip passes on the list itself or
//! a `replaceAt` of it, which keeps its length.
//!
//! LLVM can't see this itself: the checked `+ 1` and `- 1` abort rather than
//! wrap, but the bounds checks compare unsigned, and nothing tells it the list
//! the back edge passes is as long as the one it entered with. With the miss
//! edges gone, the inner loop of fannkuch's `reversePrefix` is two loads, two
//! stores and the counter arithmetic.
//!
//! A loop that counts one index down to `0` is the other shape:
//!
//! ```text
//! loop(xs, i): if i == 0 { done } else { xs[i - 1] ...; loop(replaced xs, i - 1) }
//! ```
//!
//! Past the guard, `1 <= i <= i0`. With `0 <= i0 <= len`, an index `i - 1`
//! is in bounds; with `i0 < len`, so is an index `i`. The guard may be
//! `i != 0`, or `0 < i` in any of its forms, and each trip passes on `i - 1`
//! or `i` itself. The test also asks `i0 < 2^31`, so the copy knows `i`'s
//! range as numbers: each `+`, `-` and `*` reading only `i` and constants,
//! whose answer stays inside `Int`, wraps instead of checking, and each
//! division by such a value that is at least `1` skips its checks
//! ([`Versioned::divisors`]). pidigits' spigot step divides by `2 * i - 1`.
//!
//! A loop that counts up by one to a constant `k` is the third:
//!
//! ```text
//! loop(g, i): if i == 81 { done } else { g.rows[i / 9] ...; loop(g, i + 1) }
//! ```
//!
//! With `0 <= i0 <= k`, `0 <= i < k` past the guard. The same interval
//! fixpoint bounds each index read from `i`, here `i / 9` to `0..=8`, and the
//! test asks each list to be longer than its highest index. A list may be a
//! field of a parameter every trip passes on unchanged, as sudoku's board is.
//! A short helper the loop calls is pasted in first ([`deferred::pasted`]),
//! so an index it works out, such as sudoku's `boxOf(i)`, is bounded too. A
//! division whose dividend the fixpoint keeps at `0` or above divides
//! unsigned in the copy, which LLVM lowers in fewer instructions.
//!
//! The count may also stop at a value from before the loop, as a dot product's
//! does:
//!
//! ```text
//! loop(a, b, n, i, j, k, acc): if k == n { acc } else { a[i * n + k] * b[k * n + j] ...; loop(..., k + 1, ...) }
//! ```
//!
//! The test then asks `0 <= k0 <= n0 < 2^31`, and that each value from before
//! the loop that the fixpoint reads is in `0..2^31`. Each index built from
//! them by `+`, `*` and division by a constant grows with each of them, so it
//! is highest at `k = n0 - 1`, and the test works that out: `i0 * n0 + n0 - 1`
//! must stay below `a`'s length.
//!
//! A loop over every pair `i < j` of a list's indices, as an n-body step's
//! is, counts both up to the list's own length ([`Loops::pairs`]).
//!
//! Every way back must pass the guard: one on its other side could carry an
//! index past the end, where the guard never stops it again.
//!
//! Only the LLVM backend asks, so only release builds carry the copy.

use super::deferred::{self, Callee};
use crate::compiler::middle::ir;
use crate::compiler::semantics::typed::Magnitude;
use crate::compiler::semantics::types::{FieldId, FuncIdx, Prim};
use crate::diagnostics::Invariant;
use crate::hash::{Map, Set};

/// A function with a loop versioned.
pub(super) struct Versioned {
    pub(super) code: ir::Code,
    /// The divisions and remainders in the copy whose divisor is at least `1`,
    /// by their result: neither can abort. Each says whether its dividend is
    /// never negative, so it may divide unsigned.
    pub(super) divisors: Map<ir::ValueId, bool>,
}

/// The highest start a countdown's copy takes: below it, `i * i` fits `Int`.
const COUNT_LIMIT: u64 = 1 << 31;

/// `code` with its first loop that qualifies versioned, or `None` where none
/// does. `replaced` answers the list a `replaceAt` reads, and `callee` what
/// each function it calls is: a short body is pasted where it is called
/// first, so an index a helper works out is bounded as one written in line.
pub(super) fn version<'p>(
    code: &ir::Code,
    replaced: impl Fn(&ir::Inst) -> Option<ir::ValueId>,
    callee: &dyn Fn(FuncIdx) -> Callee<'p>,
) -> Option<Versioned> {
    // Most functions read no list's length, and those need no dominator tree.
    if !code
        .blocks()
        .iter()
        .flat_map(|b| &b.insts)
        .any(|i| matches!(i, ir::Inst::ArrayLen { .. }))
    {
        return None;
    }
    let pasted = deferred::pasted(code, callee);
    let code = pasted.as_ref().unwrap_or(code);
    let loops = Loops::new(code, replaced);
    (1..code.blocks().len()).find_map(|h| loops.plan(h).map(|plan| loops.apply(&plan)))
}

/// What one loop's versioning needs: the block that enters it, the test, and
/// the checks the copy drops.
struct Plan {
    header: usize,
    /// The one block outside the loop that jumps to its header.
    entry: usize,
    /// Each check's block, whose `then` edge is the miss.
    checks: Vec<usize>,
    /// The arguments the entry passes the header.
    args: Vec<ir::ValueId>,
    /// What the test asks of values at the loop's entry, besides lengths.
    asks: Vec<(ir::BinOp, Hi, Hi)>,
    /// Each list's length at the loop's entry, with the end that must stay
    /// below it (`true`) or at most reach it.
    lens: Vec<(Entry, Hi, bool)>,
    /// What holds past the guard of a counted index.
    counts: Option<Counts>,
}

/// A list's value at a loop's entry: a value the entry passes the header, or
/// fields read out of one, innermost first.
#[derive(Clone)]
struct Entry {
    arg: ir::ValueId,
    fields: Vec<Field>,
}

/// A field read on the way to a list: the record, the field and the value
/// the loop's own read answers.
#[derive(Clone)]
struct Field {
    ty: ir::RecTy,
    field: FieldId,
    dest: ir::ValueId,
}

impl Entry {
    /// What tells two entries apart.
    fn key(&self) -> (usize, Vec<usize>) {
        let fields = self.fields.iter().map(|f| f.field.index()).collect();
        (self.arg.index(), fields)
    }
}

/// A value the test works out from values at the loop's entry: an end an
/// index stays inside.
#[derive(Clone, PartialEq)]
enum Hi {
    Const(i128),
    /// A value at the loop's entry.
    Arg(ir::ValueId),
    Add(Box<Hi>, Box<Hi>),
    Mul(Box<Hi>, Box<Hi>),
    /// A division by a constant at least `1`.
    Div(Box<Hi>, i128),
}

/// The end an index stays below (`true`) or at most reaches, where it is one
/// the plan bounds.
type EndOf<'a> = Box<dyn Fn(ir::ValueId) -> Option<(Hi, bool)> + 'a>;

/// What [`Loops::counted`] learns past a guard.
struct Counts {
    /// Each checked operation whose answer stays inside `Int`, with the
    /// operation it can be instead.
    plain: Map<ir::ValueId, ir::BinOp>,
    /// Each division or remainder by a value at least `1`, and whether its
    /// dividend is never negative.
    divisors: Map<ir::ValueId, bool>,
    /// The range of each value read from the index, with its highest value
    /// as the test works it out, where it can.
    ranges: Map<ir::ValueId, ((i128, i128), Option<Hi>)>,
    /// The values at the loop's entry the ranges take to be in
    /// `0..COUNT_LIMIT`.
    assumed: Set<ir::ValueId>,
}

/// The indices a loop's guard compares.
enum Shape {
    /// `lo < hi` past the guard.
    Pair(ir::ValueId, ir::ValueId),
    /// `0 < i` past the guard.
    Down(ir::ValueId),
    /// `i < end` past the guard, for a constant `end` or one from before the
    /// loop.
    Up(ir::ValueId, ir::ValueId),
}

struct Loops<'c, F> {
    code: &'c ir::Code,
    replaced: F,
    dom: ir::Dominance,
    preds: ir::PerBlock<Vec<ir::BlockId>>,
    /// The instruction defining each value an instruction defines.
    defs: Map<ir::ValueId, &'c ir::Inst>,
}

impl<'c, F: Fn(&ir::Inst) -> Option<ir::ValueId>> Loops<'c, F> {
    fn new(code: &'c ir::Code, replaced: F) -> Self {
        let mut defs = Map::default();
        for inst in code.blocks().iter().flat_map(|b| &b.insts) {
            for r in inst.results() {
                defs.insert(*r, inst);
            }
        }
        Loops {
            code,
            replaced,
            dom: ir::dominators(code),
            preds: code.preds(),
            defs,
        }
    }

    fn inst(&self, v: ir::ValueId) -> Option<&'c ir::Inst> {
        self.defs.get(&v).copied()
    }

    /// The arguments each edge into `h` from inside the loop passes.
    fn latches(&self, h: usize) -> impl Iterator<Item = &'c [ir::ValueId]> + '_ {
        self.latch_edges(h).map(|(_, args)| args)
    }

    /// Each edge into `h` from inside the loop: its block and arguments.
    fn latch_edges(&self, h: usize) -> impl Iterator<Item = (usize, &'c [ir::ValueId])> + '_ {
        let header = ir::BlockId::at(h);
        self.preds
            .get(header)
            .iter()
            .filter(move |p| self.dom.dominates(h, p.index()))
            .flat_map(move |p| {
                self.code
                    .get(*p)
                    .term
                    .targets()
                    .filter(move |t| t.block == header)
                    .map(|t| (p.index(), &t.args[..]))
            })
    }

    /// `v`'s value on entry to the loop `h` heads, where every trip moves it
    /// only one way, by a constant that isn't negative: up for `ops` an add,
    /// down for a subtract. Either the checked operation, or the wrapping one
    /// the middle end writes where it showed the answer stays in range. `v`
    /// is a parameter of the header: a loop is a function calling itself, so
    /// every value from before it arrives as one.
    fn start(
        &self,
        h: usize,
        entry: &[ir::ValueId],
        v: ir::ValueId,
        ops: [ir::BinOp; 2],
        step: impl Fn(ir::ValueId) -> bool,
    ) -> Option<ir::ValueId> {
        let k = self.param(h, v)?;
        let steps = self.latches(h).all(|args| {
            args.get(k)
                .is_some_and(|a| *a == v || self.stepped(*a, v, ops, &step))
        });
        steps.then(|| entry.get(k).copied()).flatten()
    }

    /// Whether `a` is `v` moved by one of `ops` with a step `step` takes.
    fn stepped(
        &self,
        a: ir::ValueId,
        v: ir::ValueId,
        ops: [ir::BinOp; 2],
        step: impl Fn(ir::ValueId) -> bool,
    ) -> bool {
        matches!(self.inst(a), Some(ir::Inst::Binary { op, lhs, rhs, .. })
            if ops.contains(op) && *lhs == v && step(*rhs))
    }

    fn param(&self, h: usize, v: ir::ValueId) -> Option<usize> {
        self.code
            .get(ir::BlockId::at(h))
            .params
            .iter()
            .position(|p| *p == v)
    }

    fn non_negative(&self, v: ir::ValueId) -> bool {
        self.constant(v).is_some_and(|c| c >= 0)
    }

    /// `v`'s value, where it is an integer constant.
    /// Whether a way back to `h` is reached from `from` without passing
    /// `h`. A jump passing a constant to a block that does nothing but branch
    /// on it goes only the way it decides: the `false` side of `a && b` jumps
    /// to a join that branches on the answer, and never takes the way back
    /// beyond it.
    fn comes_back(&self, h: usize, from: ir::BlockId) -> bool {
        let latches: Vec<usize> = self.latch_edges(h).map(|(at, _)| at).collect();
        let mut seen: Set<ir::BlockId> = Set::default();
        let mut todo = vec![from];
        while let Some(b) = todo.pop() {
            let at = b.index();
            if at == h || !seen.insert(b) {
                continue;
            }
            if latches.contains(&at) {
                return true;
            }
            let term = &self.code.get(b).term;
            match (term, self.decided(term)) {
                (_, Some(t)) => todo.push(t),
                (term, None) => todo.extend(term.targets().map(|t| t.block)),
            }
        }
        false
    }

    /// Where a jump goes on from a block that does nothing but branch on a
    /// constant the jump passes it.
    fn decided(&self, term: &ir::Term) -> Option<ir::BlockId> {
        let ir::Term::Jump(t) = term else { return None };
        let to = self.code.get(t.block);
        let ir::Term::Branch { cond, then, else_ } = &to.term else {
            return None;
        };
        let at = to.params.iter().position(|p| p == cond)?;
        let taken = match self.inst(*t.args.get(at)?)? {
            ir::Inst::Const {
                value: ir::Const::Bool(v),
                ..
            } => *v,
            _ => return None,
        };
        to.insts
            .is_empty()
            .then_some(if taken { then.block } else { else_.block })
    }

    fn constant(&self, v: ir::ValueId) -> Option<i128> {
        match self.inst(v)? {
            ir::Inst::Const {
                value: ir::Const::Int { bits, negative },
                ..
            } => {
                let m = i128::try_from(bits.get()).ok()?;
                Some(if *negative { m.saturating_neg() } else { m })
            }
            _ => None,
        }
    }

    /// The list `v` was made from by `replaceAt`s, back to the first that
    /// isn't one.
    fn unreplaced(&self, mut v: ir::ValueId) -> ir::ValueId {
        while let Some(from) = self.inst(v).and_then(|i| (self.replaced)(i)) {
            v = from;
        }
        v
    }

    /// The length at the loop's entry of a list `xs` inside it, where every
    /// trip keeps that length: `xs` comes from a header parameter every trip
    /// passes on itself or a `replaceAt` of itself.
    fn entry_len_of(
        &self,
        h: usize,
        entry: &[ir::ValueId],
        xs: ir::ValueId,
    ) -> Option<ir::ValueId> {
        let root = self.unreplaced(xs);
        let k = self.param(h, root)?;
        let kept = self
            .latches(h)
            .all(|args| args.get(k).is_some_and(|a| self.unreplaced(*a) == root));
        kept.then(|| entry.get(k).copied()).flatten()
    }

    /// `v`'s value at the loop's entry, where `v` is a parameter of the
    /// header every trip passes on unchanged.
    fn invariant(&self, h: usize, entry: &[ir::ValueId], v: ir::ValueId) -> Option<ir::ValueId> {
        let k = self.param(h, v)?;
        let kept = self.latches(h).all(|args| args.get(k) == Some(&v));
        kept.then(|| entry.get(k).copied()).flatten()
    }

    /// The versioning of the loop `h` heads, where it qualifies.
    fn plan(&self, h: usize) -> Option<Plan> {
        let header = ir::BlockId::at(h);
        let preds = self.preds.get(header);
        let mut outside = preds.iter().filter(|p| !self.dom.dominates(h, p.index()));
        let (Some(entry), None) = (outside.next(), outside.next()) else {
            return None;
        };
        let ir::Term::Jump(into) = &self.code.get(*entry).term else {
            return None;
        };
        // A block entered once, with no way back, is no loop: every value in
        // it would read as one that never moves.
        self.latches(h).next()?;
        // The guard: the first branch, past jumps nothing else enters. The
        // header is entered from outside and from a latch, so a walk back to
        // it stops here too.
        let mut at = header;
        while let ir::Term::Jump(t) = &self.code.get(at).term {
            if self.preds.get(t.block).len() != 1 {
                return None;
            }
            at = t.block;
        }
        let ir::Term::Branch { cond, then, else_ } = &self.code.get(at).term else {
            return None;
        };
        let Some(ir::Inst::Binary {
            op,
            prim: Prim::I64,
            lhs,
            rhs,
            ..
        }) = self.inst(*cond)
        else {
            return None;
        };
        let zero = |v: &ir::ValueId| self.constant(*v) == Some(0);
        // A constant an index counts up to.
        let limit = |v: &ir::ValueId| {
            self.constant(*v)
                .filter(|k| (1..=i128::from(COUNT_LIMIT)).contains(k))
        };
        // `lo < hi`, `0 < i` or `i < end`, on the edge to `past`.
        let (shape, past) = match op {
            ir::BinOp::Eq if zero(rhs) => (Shape::Down(*lhs), else_),
            ir::BinOp::Ne if zero(rhs) => (Shape::Down(*lhs), then),
            ir::BinOp::Eq => (Shape::Up(*lhs, *rhs), else_),
            ir::BinOp::Ne => (Shape::Up(*lhs, *rhs), then),
            ir::BinOp::Lt => (Shape::Pair(*lhs, *rhs), then),
            ir::BinOp::Ge => (Shape::Pair(*lhs, *rhs), else_),
            ir::BinOp::Gt => (Shape::Pair(*rhs, *lhs), then),
            ir::BinOp::Le => (Shape::Pair(*rhs, *lhs), else_),
            _ => return None,
        };
        let up = [ir::BinOp::AddChecked, ir::BinOp::Add];
        let down = [ir::BinOp::SubChecked, ir::BinOp::Sub];
        let one = |v: ir::ValueId| self.constant(v) == Some(1);
        // `lo < hi` counting `lo` up by one to a constant, or to a value from
        // before the loop, is the count up.
        let counts_up = |lo, hi| {
            (limit(&hi).is_some() || self.invariant(h, &into.args, hi).is_some())
                && self.start(h, &into.args, lo, up, one).is_some()
        };
        let shape = match shape {
            Shape::Pair(lo, hi) if zero(&lo) => Shape::Down(hi),
            Shape::Pair(lo, hi) if counts_up(lo, hi) => Shape::Up(lo, hi),
            shape => shape,
        };
        let other = if past.block == then.block {
            else_
        } else {
            then
        };
        let past = past.block.index();
        if self.preds.get(ir::BlockId::at(past)).len() != 1 {
            return None;
        }
        // A way back on the guard's other side could carry an index past
        // its end, where the guard no longer stops it.
        if self.comes_back(h, other.block) {
            return None;
        }
        // What the test asks, the facts a counted index gives past the guard,
        // and for each index the end it stays below (`true`) or at most
        // reaches.
        let mut asks = Vec::new();
        // The index of a count to a value from before the loop.
        let mut upto = None;
        let at_least_zero = |v| (ir::BinOp::Ge, Hi::Arg(v), Hi::Const(0));
        let below = |v, c| (ir::BinOp::Lt, Hi::Arg(v), Hi::Const(c));
        let (counts, ends): (_, EndOf<'_>) = match shape {
            Shape::Pair(lo, hi) => {
                let lo0 = self.start(h, &into.args, lo, up, |v| self.non_negative(v))?;
                let hi0 = self.start(h, &into.args, hi, down, |v| self.non_negative(v))?;
                asks.push(at_least_zero(lo0));
                (
                    None,
                    Box::new(move |index| {
                        (index == hi)
                            .then_some((Hi::Arg(hi0), true))
                            .or((index == lo).then_some((Hi::Arg(hi0), false)))
                    }),
                )
            }
            // A countdown's `lo` is `i - 1`, so `i0 <= len` keeps it in
            // bounds.
            Shape::Down(i) => {
                let i0 = self.start(h, &into.args, i, down, one)?;
                asks.push(at_least_zero(i0));
                asks.push(below(i0, i128::from(COUNT_LIMIT)));
                let range = (1, i128::from(COUNT_LIMIT - 1));
                (
                    Some(self.counted(i, (range, None), past, |_| None)),
                    Box::new(move |index| {
                        (index == i).then_some((Hi::Arg(i0), true)).or(self
                            .stepped(index, i, down, one)
                            .then_some((Hi::Arg(i0), false)))
                    }),
                )
            }
            // Counting up by one from `i0` to `end`, with `0 <= i0 <= end`,
            // `0 <= i < end` past the guard: each index's range, read from
            // `i`'s, bounds it.
            Shape::Up(i, end) => {
                let i0 = self.start(h, &into.args, i, up, one)?;
                asks.push(at_least_zero(i0));
                // Only a count to a value from before the loop reads others
                // from before it: one to a constant keeps the tests it had.
                let (top, others) = match self.constant(end) {
                    Some(_) => {
                        let k = limit(&end)?;
                        asks.push(below(i0, k.saturating_add(1)));
                        let top = ((0, k.saturating_sub(1)), Hi::Const(k.saturating_sub(1)));
                        (top, false)
                    }
                    None => {
                        let Some(n0) = self.invariant(h, &into.args, end) else {
                            return self.pairs(h, entry.index(), &into.args, (i, i0), end, past);
                        };
                        upto = Some(i);
                        asks.push((ir::BinOp::Le, Hi::Arg(i0), Hi::Arg(n0)));
                        asks.push(below(n0, i128::from(COUNT_LIMIT)));
                        let hi = Hi::Add(Box::new(Hi::Arg(n0)), Box::new(Hi::Const(-1)));
                        (((0, i128::from(COUNT_LIMIT - 2)), hi), true)
                    }
                };
                let counts = self.counted(i, (top.0, Some(top.1)), past, |v| {
                    others.then(|| self.invariant(h, &into.args, v)).flatten()
                });
                for v in &counts.assumed {
                    asks.push(at_least_zero(*v));
                    asks.push(below(*v, i128::from(COUNT_LIMIT)));
                }
                let ranges = counts.ranges.clone();
                (
                    Some(counts),
                    Box::new(move |index| match ranges.get(&index) {
                        Some(((lo, _), Some(hi))) if *lo >= 0 => Some((hi.clone(), true)),
                        _ => None,
                    }),
                )
            }
        };
        let mut checks = Vec::new();
        let mut lens: Vec<(Entry, Hi, bool)> = Vec::new();
        for (id, index, array) in self.bounds_checks(past) {
            let Some((end, strict)) = ends(index) else {
                continue;
            };
            let Some(entry) = self.entry_list(h, &into.args, array) else {
                continue;
            };
            checks.push(id);
            upto = upto.filter(|i| *i == index);
            let known = lens.iter_mut().find(|(e, at, _)| {
                e.key() == entry.key()
                    && match (at, &end) {
                        (Hi::Const(_), Hi::Const(_)) => true,
                        (a, b) => a == b,
                    }
            });
            match known {
                Some((_, at, s)) => {
                    // The highest constant end, and a strict test where any
                    // index needs one.
                    if let (Hi::Const(a), Hi::Const(b)) = (&*at, &end) {
                        *at = Hi::Const((*a).max(*b));
                    }
                    *s |= strict;
                }
                None => lens.push((entry, end, strict)),
            }
        }
        // A count to a value from before the loop that only reads at the
        // index itself gains little: once inlined, LLVM often proves those
        // reads itself, and the test would cost more than it saves (queens).
        (!checks.is_empty() && upto.is_none()).then_some(Plan {
            header: h,
            entry: entry.index(),
            args: into.args.clone(),
            checks,
            asks,
            lens,
            counts,
        })
    }

    /// The versioning of a loop over every pair `i < j` of a list's indices,
    /// as an n-body step's is:
    ///
    /// ```text
    /// loop(xs, i, j): n = len(xs); if i == n { done } else if j == n { loop(xs, i + 1, i + 2) }
    ///                 else { xs[i] ... xs[j] ...; loop(replaced xs, i, j + 1) }
    /// ```
    ///
    /// Each trip keeps `0 <= i <= n`, and `j <= n` whenever `i < n`: a trip
    /// past `i != n` passes `i` or `i + 1`, and for `j` either `j` itself,
    /// `j + 1` past `j != n`, `i + 1`, or `i + 2` beside `i + 1`. Past both
    /// guards `0 <= i < n` and `0 <= j < n`, so the test asks only
    /// `0 <= i0 <= n0` and `0 <= j0 <= n0`.
    fn pairs(
        &self,
        h: usize,
        entry: usize,
        args: &[ir::ValueId],
        (i, i0): (ir::ValueId, ir::ValueId),
        n: ir::ValueId,
        past: usize,
    ) -> Option<Plan> {
        let Some(ir::Inst::ArrayLen { array, .. }) = self.inst(n) else {
            return None;
        };
        let list = self.entry_list(h, args, *array)?;
        // The second guard, `j == n`, ends the block past the first.
        let ir::Term::Branch { cond, then, else_ } = &self.code.get(ir::BlockId::at(past)).term
        else {
            return None;
        };
        let (j, inside) = Some(match self.inst(*cond)? {
            ir::Inst::Binary {
                op,
                prim: Prim::I64,
                lhs,
                rhs,
                ..
            } if *rhs == n => match op {
                ir::BinOp::Eq => (*lhs, else_.block.index()),
                ir::BinOp::Ne => (*lhs, then.block.index()),
                _ => return None,
            },
            _ => return None,
        })
        // An `if`'s sides are each entered only from it.
        .filter(|&(_, b)| self.preds.get(ir::BlockId::at(b)).len() == 1)?;
        let (ki, kj) = (self.param(h, i)?, self.param(h, j)?);
        let j0 = *args.get(kj)?;
        let up = [ir::BinOp::AddChecked, ir::BinOp::Add];
        let one = |v: ir::ValueId| self.constant(v) == Some(1);
        // In the copy `i <= n` and `j <= n + 1`, so neither `+ 1` leaves
        // `Int`.
        let mut plain = Map::default();
        for (at, latch) in self.latch_edges(h) {
            let (i1, j1) = (*latch.get(ki)?, *latch.get(kj)?);
            let stepped = self.stepped(i1, i, up, one);
            if stepped {
                plain.insert(i1, ir::BinOp::Add);
            }
            // `i + 2` stays inside the list only beside `i + 1`.
            let past_i = |v| {
                (self.constant(v))
                    .is_some_and(|c| (1..=i128::from(stepped).saturating_add(1)).contains(&c))
            };
            if self.stepped(j1, j, up, one) && self.dom.dominates(inside, at) {
                plain.insert(j1, ir::BinOp::Add);
            } else if !(j1 == j || self.stepped(j1, i, up, past_i)) {
                return None;
            }
        }
        let checks: Vec<usize> = (self.bounds_checks(inside))
            .filter(|(_, index, array)| {
                [i, j].contains(index)
                    && self
                        .entry_list(h, args, *array)
                        .is_some_and(|e| e.key() == list.key())
            })
            .map(|(id, ..)| id)
            .collect();
        let at_least_zero = |v| (ir::BinOp::Ge, Hi::Arg(v), Hi::Const(0));
        (!checks.is_empty()).then(|| Plan {
            header: h,
            entry,
            args: args.to_vec(),
            checks,
            asks: vec![at_least_zero(i0), at_least_zero(j0)],
            lens: vec![
                (list.clone(), Hi::Arg(i0), false),
                (list, Hi::Arg(j0), false),
            ],
            counts: Some(Counts {
                plain,
                divisors: Map::default(),
                ranges: Map::default(),
                assumed: Set::default(),
            }),
        })
    }

    /// Each block `past` dominates that ends in a bounds check: the block,
    /// the index, and the list whose length it reads.
    fn bounds_checks(
        &self,
        past: usize,
    ) -> impl Iterator<Item = (usize, ir::ValueId, ir::ValueId)> + '_ {
        (self.code.iter())
            .filter(move |(id, _)| self.dom.dominates(past, id.index()))
            .filter_map(|(id, block)| {
                let ir::Term::Branch { cond, .. } = &block.term else {
                    return None;
                };
                let Some(ir::Inst::Binary {
                    op: ir::BinOp::Ge,
                    prim: Prim::U64,
                    lhs,
                    rhs,
                    ..
                }) = self.inst(*cond)
                else {
                    return None;
                };
                match self.inst(*rhs)? {
                    ir::Inst::ArrayLen { array, .. } => Some((id.index(), *lhs, *array)),
                    _ => None,
                }
            })
    }

    /// The list `xs` inside the loop `h` heads, at the loop's entry, where
    /// every trip keeps its length: a header parameter every trip passes on
    /// itself or a `replaceAt` of itself, or fields of a header parameter
    /// every trip passes on unchanged.
    fn entry_list(&self, h: usize, entry: &[ir::ValueId], xs: ir::ValueId) -> Option<Entry> {
        if let Some(arg) = self.entry_len_of(h, entry, xs) {
            return Some(Entry {
                arg,
                fields: Vec::new(),
            });
        }
        let mut fields = Vec::new();
        let mut at = xs;
        while let Some(ir::Inst::GetField {
            dest,
            agg,
            ty,
            field,
        }) = self.inst(at)
        {
            fields.push(Field {
                ty: *ty,
                field: *field,
                dest: *dest,
            });
            at = *agg;
        }
        fields.reverse();
        let k = self.param(h, at).filter(|_| !fields.is_empty())?;
        let kept = self.latches(h).all(|args| args.get(k) == Some(&at));
        kept.then(|| entry.get(k).copied())
            .flatten()
            .map(|arg| Entry { arg, fields })
    }

    /// What holds in every block past its guard for an index `i` inside
    /// `seed`. `outside` answers a value's value at the loop's entry, where
    /// it is one from before the loop; the ranges take each such value they
    /// read to be in `0..COUNT_LIMIT` ([`Counts::assumed`]).
    fn counted(
        &self,
        i: ir::ValueId,
        seed: ((i128, i128), Option<Hi>),
        past: usize,
        outside: impl Fn(ir::ValueId) -> Option<ir::ValueId>,
    ) -> Counts {
        let mut range: Map<ir::ValueId, ((i128, i128), Option<Hi>)> = Map::default();
        range.insert(i, seed);
        let mut plain = Map::default();
        let mut divisors = Map::default();
        let mut assumed = Set::default();
        let blocks: Vec<&ir::Block> = (self.code.iter())
            .filter(|(id, _)| self.dom.dominates(past, id.index()))
            .map(|(_, b)| b)
            .collect();
        // Each pass learns at least one more range, or stops.
        loop {
            let known = range.len();
            for inst in blocks.iter().flat_map(|b| &b.insts) {
                let ir::Inst::Binary {
                    dest,
                    op,
                    prim: Prim::I64,
                    lhs,
                    rhs,
                    ..
                } = inst
                else {
                    continue;
                };
                if range.contains_key(dest) {
                    continue;
                }
                // A value's range, its highest value as the test works it
                // out, and the value at the entry it takes to be in range.
                let of = |v: &ir::ValueId| {
                    if let Some((ends, hi)) = range.get(v) {
                        return Some((*ends, hi.clone(), None));
                    }
                    if let Some(c) = self.constant(*v) {
                        return Some(((c, c), Some(Hi::Const(c)), None));
                    }
                    let e = outside(*v)?;
                    Some(((0, i128::from(COUNT_LIMIT - 1)), Some(Hi::Arg(e)), Some(e)))
                };
                let right = of(rhs);
                if let (ir::BinOp::Div | ir::BinOp::Rem, Some(((c, d), _, re))) = (op, &right) {
                    let (c, d) = (*c, *d);
                    if c >= 1 {
                        divisors.insert(*dest, false);
                        assumed.extend(*re);
                        // A value that isn't negative, divided by one at
                        // least `1`, stays between `0` and itself.
                        if let Some(((a, b), lh, le)) = of(lhs).filter(|((a, _), ..)| *a >= 0) {
                            let ends = match op {
                                ir::BinOp::Div => {
                                    (a.checked_div(d).unwrap_or(0), b.checked_div(c).unwrap_or(b))
                                }
                                _ => (0, b.min(d.saturating_sub(1))),
                            };
                            let hi = match (op, lh) {
                                (ir::BinOp::Rem, _) | (_, Some(Hi::Const(_))) => {
                                    Some(Hi::Const(ends.1))
                                }
                                (_, Some(h)) if c == d => Some(Hi::Div(Box::new(h), c)),
                                _ => None,
                            };
                            assumed.extend(le);
                            divisors.insert(*dest, true);
                            range.insert(*dest, (ends, hi));
                        }
                    }
                    continue;
                }
                let (Some(((a, b), lh, le)), Some(((c, d), rh, re))) = (of(lhs), right) else {
                    continue;
                };
                let (to, ends) = match op {
                    ir::BinOp::AddChecked | ir::BinOp::Add => {
                        (ir::BinOp::Add, [a.saturating_add(c), b.saturating_add(d)])
                    }
                    ir::BinOp::SubChecked | ir::BinOp::Sub => {
                        (ir::BinOp::Sub, [a.saturating_sub(d), b.saturating_sub(c)])
                    }
                    ir::BinOp::MulChecked | ir::BinOp::Mul => {
                        let p = [a, b].map(|x| [c, d].map(|y| x.saturating_mul(y)));
                        let p = p.as_flattened();
                        let (lo, hi) = (p.iter().min(), p.iter().max());
                        (ir::BinOp::Mul, [*lo.or_ice("four"), *hi.or_ice("four")])
                    }
                    _ => continue,
                };
                let fits = |v: i128| i64::try_from(v).is_ok();
                if !ends.iter().all(|v| fits(*v)) {
                    continue;
                }
                // Each end grows with `+`'s operands, and with `*`'s where
                // neither is negative.
                let hi = match (lh, rh) {
                    (Some(Hi::Const(_)), Some(Hi::Const(_))) => Some(Hi::Const(ends[1])),
                    (Some(x), Some(y)) => match to {
                        ir::BinOp::Add => Some(Hi::Add(Box::new(x), Box::new(y))),
                        ir::BinOp::Sub if c == d => {
                            (c.checked_neg()).map(|c| Hi::Add(Box::new(x), Box::new(Hi::Const(c))))
                        }
                        ir::BinOp::Mul if a >= 0 && c >= 0 => {
                            Some(Hi::Mul(Box::new(x), Box::new(y)))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                assumed.extend(le.into_iter().chain(re));
                range.insert(*dest, ((ends[0], ends[1]), hi));
                plain.insert(*dest, to);
            }
            if range.len() == known {
                break;
            }
        }
        Counts {
            plain,
            divisors,
            ranges: range,
            assumed,
        }
    }

    /// `plan` carried out on a copy of the code.
    fn apply(&self, plan: &Plan) -> Versioned {
        let mut code = self.code.clone();
        let region: Vec<usize> = (0..code.blocks().len())
            .filter(|b| self.dom.dominates(plan.header, *b))
            .collect();
        // The test, at the end of the entry block.
        let mut test = Vec::new();
        let emit = |code: &mut ir::Code,
                    test: &mut Vec<ir::Inst>,
                    ty: ir::Type,
                    f: &dyn Fn(ir::ValueId) -> ir::Inst| {
            let dest = code.value(ty);
            test.push(f(dest));
            dest
        };
        let compare = |op, prim, lhs, rhs| {
            move |dest| ir::Inst::Binary {
                dest,
                op,
                prim,
                lhs,
                rhs,
                site: ir::Site::NONE,
            }
        };
        // The test's own divisions, each by a constant at least `1`.
        let mut divided = Vec::new();
        // `hi` worked out at the end of the entry block. Its operations wrap:
        // where the test's other asks fail, the loop runs as written whatever
        // this answers.
        fn work_out(
            code: &mut ir::Code,
            test: &mut Vec<ir::Inst>,
            divided: &mut Vec<ir::ValueId>,
            hi: &Hi,
        ) -> ir::ValueId {
            let (op, lhs, rhs) = match hi {
                Hi::Arg(v) => return *v,
                Hi::Const(c) => {
                    let dest = code.value(ir::Type::I64);
                    test.push(ir::Inst::Const {
                        dest,
                        value: ir::Const::Int {
                            bits: Magnitude::new(c.unsigned_abs()),
                            negative: *c < 0,
                        },
                    });
                    return dest;
                }
                Hi::Add(a, b) => (ir::BinOp::Add, &**a, &**b),
                Hi::Mul(a, b) => (ir::BinOp::Mul, &**a, &**b),
                Hi::Div(a, c) => (ir::BinOp::Div, &**a, &Hi::Const(*c)),
            };
            let lhs = work_out(code, test, divided, lhs);
            let rhs = work_out(code, test, divided, rhs);
            let dest = code.value(ir::Type::I64);
            test.push(ir::Inst::Binary {
                dest,
                op,
                prim: Prim::I64,
                lhs,
                rhs,
                site: ir::Site::NONE,
            });
            if op == ir::BinOp::Div {
                divided.push(dest);
            }
            dest
        }
        let mut tests = Vec::new();
        // The start's lower bound, the lengths, then the rest: tests in
        // another order lead LLVM to lower some divisions twice (sudoku).
        let (first, rest) = plan.asks.split_at(plan.asks.len().min(1));
        let ask = |code: &mut _, test: &mut _, divided: &mut _, asks: &[_]| {
            asks.iter()
                .map(|(op, lhs, rhs)| {
                    let lhs = work_out(code, test, divided, lhs);
                    (*op, lhs, work_out(code, test, divided, rhs))
                })
                .collect::<Vec<_>>()
        };
        tests.extend(ask(&mut code, &mut test, &mut divided, first));
        for (entry, end, strict) in &plan.lens {
            let mut xs = entry.arg;
            for f in &entry.fields {
                xs = emit(&mut code, &mut test, self.code.ty_of(f.dest), &|dest| {
                    ir::Inst::GetField {
                        dest,
                        agg: xs,
                        ty: f.ty,
                        field: f.field,
                    }
                });
            }
            let len = emit(&mut code, &mut test, ir::Type::I64, &|dest| {
                ir::Inst::ArrayLen { dest, array: xs }
            });
            let end = work_out(&mut code, &mut test, &mut divided, end);
            let op = if *strict {
                ir::BinOp::Lt
            } else {
                ir::BinOp::Le
            };
            tests.push((op, end, len));
        }
        tests.extend(ask(&mut code, &mut test, &mut divided, rest));
        let mut all = None;
        for (op, lhs, rhs) in tests {
            let fits = emit(
                &mut code,
                &mut test,
                ir::Type::I1,
                &compare(op, Prim::I64, lhs, rhs),
            );
            all = Some(match all {
                Some(all) => emit(
                    &mut code,
                    &mut test,
                    ir::Type::I1,
                    &compare(ir::BinOp::BitAnd, Prim::Bool, all, fits),
                ),
                None => fits,
            });
        }
        let all = all.or_ice("the test asks at least the start");
        let (plain, divisors) = match &plan.counts {
            Some(counts) => (&counts.plain, &counts.divisors),
            None => (&Map::default(), &Map::default()),
        };
        // The copy: fresh blocks and values, renamed inside it.
        let copies: Vec<ir::BlockId> = region
            .iter()
            .map(|b| {
                let types: Vec<ir::Type> = self
                    .code
                    .get(ir::BlockId::at(*b))
                    .params
                    .iter()
                    .map(|p| self.code.ty_of(*p))
                    .collect();
                code.block(&types)
            })
            .collect();
        let blocks: Map<usize, ir::BlockId> =
            region.iter().copied().zip(copies.iter().copied()).collect();
        let mut values: Map<ir::ValueId, ir::ValueId> = Map::default();
        for (b, copy) in region.iter().zip(&copies) {
            let from = self.code.get(ir::BlockId::at(*b));
            values.extend(
                from.params
                    .iter()
                    .copied()
                    .zip(code.get(*copy).params.clone()),
            );
            for r in from.insts.iter().flat_map(|i| i.results()) {
                values.insert(*r, code.value(self.code.ty_of(*r)));
            }
        }
        let rename = |v: &mut ir::ValueId| *v = values.get(v).copied().unwrap_or(*v);
        let unreachable = code.block(&[]);
        for (b, copy) in region.iter().zip(&copies) {
            let from = self.code.get(ir::BlockId::at(*b));
            let mut insts = from.insts.clone();
            for inst in &mut insts {
                if let ir::Inst::Binary { dest, op, .. } = inst {
                    if let Some(to) = plain.get(dest) {
                        *op = *to;
                    }
                }
                inst.operands_mut(rename);
                if let Some(r) = inst.results_mut() {
                    rename(r);
                }
            }
            let mut term = from.term.clone();
            match &mut term {
                ir::Term::Branch { cond: v, .. }
                | ir::Term::Switch { on: v, .. }
                | ir::Term::Return(v) => rename(v),
                ir::Term::Jump(_) | ir::Term::Unreachable => {}
            }
            for t in term.targets_mut() {
                t.block = blocks.get(&t.block.index()).copied().unwrap_or(t.block);
                t.args.iter_mut().for_each(rename);
            }
            if let (true, ir::Term::Branch { then, .. }) = (plan.checks.contains(b), &mut term) {
                *then = ir::Target::to(unreachable);
            }
            let to = code.get_mut(*copy);
            to.insts = insts;
            to.term = term;
        }
        // The entry branches on the test, through a block of its own each way,
        // so each header is still reached by a jump.
        let header = blocks
            .get(&plan.header)
            .copied()
            .or_ice("a header dominates itself");
        let to_copy = code.block(&[]);
        code.get_mut(to_copy).term = ir::Term::Jump(ir::Target::new(header, plan.args.clone()));
        let to_loop = code.block(&[]);
        code.get_mut(to_loop).term = ir::Term::Jump(ir::Target::new(
            ir::BlockId::at(plan.header),
            plan.args.clone(),
        ));
        let block = code.get_mut(ir::BlockId::at(plan.entry));
        block.insts.extend(test);
        block.term = ir::Term::Branch {
            cond: all,
            then: ir::Target::to(to_copy),
            else_: ir::Target::to(to_loop),
        };
        // A miss path's copy is entered from nowhere now, and the emitter
        // leaves a block it never reaches without a terminator.
        code.retain_reachable();
        // The test's divisions are of ends, which it asks to be at least `0`
        // only after it works them out, so those stay signed.
        let divisors = (divisors.iter())
            .filter_map(|(d, u)| values.get(d).map(|v| (*v, *u)))
            .chain(divided.into_iter().map(|d| (d, false)))
            .collect();
        Versioned { code, divisors }
    }
}
