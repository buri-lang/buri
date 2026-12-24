//! Deferred overflow checks: a copy of a loop with no effects in which every
//! checked `Int` `+`, `-` and `*` wraps. The copy runs first. Each way out of
//! it asks once whether any of those operations could have left `Int`, and
//! when one could, the loop runs again from its start as written, with every
//! check, and stops where that run stops.
//!
//! A check per operation is a branch to an abort, and a loop with an early
//! exit is one LLVM doesn't vectorize. Without them, a fold over a `map` and a
//! `filter` vectorizes.
//!
//! **What the copy records.** The copy keeps the lowest and highest value of
//! each *source*: a value from inside the loop that a wrapping operation reads
//! and that no such operation made, such as a list element. Every wrapping
//! operation reads one source through a chain of steps, each with a value
//! from outside the loop or a constant: `+ c`, `- c`, `c - x`, `* constant`,
//! `/ constant`. Each step is monotone, so where neither end of a source's
//! range leaves `Int` at any step, no value in between does. A `% constant`
//! starts a chain of its own, below the constant. A `+`, `-` or `*` of two
//! values that each have a range takes their ends' sums or products; for a
//! `*`, every end must stay below `2^31` in size. A running total `a + t`
//! (or `a - t`) whose `a` comes round the loop is a *sum*: it can't leave
//! `Int` while `|start| < 2^62`, every `|t| < 2^32` and fewer than `2^30`
//! sums have run, so the copy also counts its trips. The loop's index is
//! read as a source without being recorded: it runs from its start up to
//! what it is on the way out, so those are its ends. A counted `list.range`
//! is the loop whose elements are its index.
//!
//! **Why that answers as the loop does.** Up to the first operation that
//! leaves `Int`, the copy computes what the loop computes. That operation's
//! source value was recorded, so the test at the way out finds it out of
//! range. When the test passes, nothing left `Int` and the copy's answer is
//! the loop's. When it fails, the loop runs as written from the copy's own
//! start: the copy wrote nothing and counted nothing, so that run stops
//! exactly where the program would have stopped without the copy, with the
//! same message. Only the time spent differs.
//!
//! **What qualifies.** A loop with no loop inside it, entered by one jump.
//! Its instructions read and compute only: no count, no store, no abort but
//! the checked operations and an `Int` `/` or `%` by a constant that is
//! neither `0` nor `-1`. A call is pasted in first where its body is a short
//! run of such instructions that the unit's key carries; a conversion that
//! answers its target type stays a call; any other call stops the loop
//! qualifying. Every checked operation is at `Int`, and each is a
//! step or a sum. One test, in a block every trip runs, leaves the loop when
//! an index reaches an end from outside it, and the index grows by `1` every
//! trip with the middle end's own wrapping `+`. So the copy ends after as many
//! trips as the loop, whatever its wrapped values are. A list is read only at
//! that index or at one from outside the loop. These are the loops `lower`
//! writes for `core/list`'s folds, and those of a function that calls itself
//! with its index one higher until a list's `get` finds nothing.
//!
//! **The copy is of the loop alone.** The blocks after it, which the loop and
//! its copy both lead to, read the loop's values through parameters of their
//! own that every way out passes. A block after the loop that more than one
//! of its ways out leads to, and that reads one of its values, stops the loop
//! qualifying. Every loop in a function that qualifies gets a copy.
//!
//! No loop versioning made ([`super::versioned`]) is one of these.
//!
//! Only the LLVM backend asks: on the stencil backend a check is one branch
//! after a flag-setting add, and a recorded range costs more than it.
//!
//! And only for aarch64. The generic x86-64 CPU has SSE2 alone, with no
//! compare or multiply of 64-bit lanes, so LLVM keeps the copy scalar there,
//! and a scalar copy costs more than the checks it skips: its ranges are two
//! `cmov`s per source. CI counted `kernel/pipeline` on x86_64 at 160.2M with
//! the copy against 110.1M without it. The test is of the triple because
//! every build targets its triple's generic CPU (`target::machine`), so the
//! triple alone fixes the lane operations; LLVM's C API has no cost query to
//! ask whether a copy would vectorize. A target with 64-bit lane compares on
//! x86_64 would need its own measurement.

use crate::compiler::middle::ir;
use crate::compiler::semantics::typed::Magnitude;
use crate::compiler::semantics::types::{FuncIdx, Prim, Scalar};
use crate::diagnostics::Invariant;
use crate::hash::{Map, Set};

/// What a call in a loop is to the copy.
pub(super) enum Callee<'p> {
    /// A body to paste where the call is: one in this unit, or one the unit
    /// copies in, so the unit's key already carries it.
    Body(&'p ir::Code),
    /// A function that neither aborts nor has an effect, kept as a call.
    Pure,
    /// Anything else, which stops a loop that calls it qualifying.
    Other,
}

/// `code` with each loop that qualifies given a deferred copy, or `None`
/// where none does. `callee` says what each function it calls is.
pub(super) fn defer<'p>(
    code: &ir::Code,
    callee: &dyn Fn(FuncIdx) -> Callee<'p>,
) -> Option<ir::Code> {
    // Most functions have no loop, and those need nothing pasted.
    code.iter()
        .any(|(id, b)| b.term.targets().any(|t| t.block <= id))
        .then_some(())?;
    let pasted = pasted(code, callee);
    let code = pasted.as_ref().unwrap_or(code);
    // Most functions have no checked operation, and those need no dominator
    // tree.
    code.blocks()
        .iter()
        .flat_map(|b| &b.insts)
        .any(|i| matches!(i, ir::Inst::Binary { op, .. } if checked(*op)))
        .then_some(())?;
    let calls: Set<FuncIdx> = code
        .blocks()
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|i| match i {
            ir::Inst::Call { func, .. } => Some(*func),
            _ => None,
        })
        .filter(|f| matches!(callee(*f), Callee::Pure))
        .collect();
    // A copy only adds blocks, so the loops written are the blocks before
    // the first copy, each tried once, in order.
    let written = code.blocks().len();
    let mut done: Option<ir::Code> = None;
    let mut from = 1;
    loop {
        let loops = Loops::new(done.as_ref().unwrap_or(code), &calls);
        let Some((next, header)) = (from..written)
            .find_map(|h| loops.plan(h))
            .map(|plan| (loops.apply(&plan), plan.header))
        else {
            return done;
        };
        from = header.saturating_add(1);
        done = Some(next);
    }
}

/// The most instructions a pasted body may hold.
const PASTED: usize = 24;

/// `code` with each call of a body [`Callee::Body`] gives pasted where the
/// call was; `None` where nothing was pasted. So a loop that calls a small
/// function, as LLVM would inline it, defers that function's operations with
/// its own.
pub(super) fn pasted<'p>(
    code: &ir::Code,
    callee: &dyn Fn(FuncIdx) -> Callee<'p>,
) -> Option<ir::Code> {
    let calls = |i: &ir::Inst| matches!(i, ir::Inst::Call { func, .. } if matches!(callee(*func), Callee::Body(_)));
    code.blocks()
        .iter()
        .flat_map(|b| &b.insts)
        .any(calls)
        .then_some(())?;
    let mut next = code.clone();
    let mut any = false;
    for (id, block) in code.iter() {
        let mut insts = Vec::with_capacity(block.insts.len());
        for inst in &block.insts {
            let body = match inst {
                ir::Inst::Call { dest, func, args } => match callee(*func) {
                    Callee::Body(body) => paste(&mut next, body, *dest, args),
                    Callee::Pure | Callee::Other => None,
                },
                _ => None,
            };
            any |= body.is_some();
            match body {
                Some(body) => insts.extend(body),
                None => insts.push(inst.clone()),
            }
        }
        next.get_mut(id).insts = insts;
    }
    any.then_some(next)
}

/// `body`'s instructions, called with `args`, as instructions of `code`,
/// the one that makes what `body` returns answering `dest`; `None` where
/// `body` isn't one block of at most [`PASTED`] instructions that read and
/// compute.
fn paste(
    code: &mut ir::Code,
    body: &ir::Code,
    dest: ir::ValueId,
    args: &[ir::ValueId],
) -> Option<Vec<ir::Inst>> {
    let block = body.get(ir::BlockId::ENTRY);
    let ir::Term::Return(answer) = block.term else {
        return None;
    };
    let reads = |inst: &ir::Inst| match inst {
        ir::Inst::Const { value, .. } => !matches!(value, ir::Const::Str(_)),
        ir::Inst::Unary { .. }
        | ir::Inst::Binary { .. }
        | ir::Inst::GetField { .. }
        | ir::Inst::GetTag { .. }
        | ir::Inst::ArrayLen { .. }
        | ir::Inst::ArrayGet { .. }
        | ir::Inst::Call { .. } => true,
        _ => false,
    };
    let small = block.insts.len() <= PASTED;
    let made = block.insts.iter().any(|i| i.results().contains(&answer));
    (small && made && block.insts.iter().all(reads)).then_some(())?;
    let mut values: Map<ir::ValueId, ir::ValueId> = block
        .params
        .iter()
        .copied()
        .zip(args.iter().copied())
        .collect();
    let mut out = Vec::with_capacity(block.insts.len());
    for inst in &block.insts {
        let mut inst = inst.clone();
        inst.operands_mut(|v| *v = values.get(v).copied().unwrap_or(*v));
        inst.results_mut().into_iter().for_each(|r| {
            let to = match *r == answer {
                true => dest,
                false => code.value(body.ty_of(*r)),
            };
            values.insert(*r, to);
            *r = to;
        });
        if let ir::Inst::Unary { site, .. } | ir::Inst::Binary { site, .. } = &mut inst {
            *site = (body.site_place(*site)).map_or(ir::Site::NONE, |p| code.site(p.into()));
        }
        out.push(inst);
    }
    Some(out)
}

/// Swaps each value a terminator reads itself, not counting its edges'
/// arguments.
fn term_operands(term: &mut ir::Term, mut swap: impl FnMut(&mut ir::ValueId)) {
    match term {
        ir::Term::Branch { cond: v, .. } | ir::Term::Switch { on: v, .. } | ir::Term::Return(v) => {
            swap(v)
        }
        ir::Term::Jump(_) | ir::Term::Unreachable => {}
    }
}

fn checked(op: ir::BinOp) -> bool {
    matches!(
        op,
        ir::BinOp::AddChecked | ir::BinOp::SubChecked | ir::BinOp::MulChecked
    )
}

/// The wrapping operation a checked one becomes.
fn wrapping(op: ir::BinOp) -> ir::BinOp {
    match op {
        ir::BinOp::AddChecked => ir::BinOp::Add,
        ir::BinOp::SubChecked => ir::BinOp::Sub,
        ir::BinOp::MulChecked => ir::BinOp::Mul,
        other => other,
    }
}

const MAX: i128 = i64::MAX as i128;
const MIN: i128 = i64::MIN as i128;
/// A sum's terms stay below this in size.
const TERM: i128 = 1 << 32;
/// A sum's start stays below this in size.
const START: i128 = 1 << 62;
/// Both sides of a product of two ranges stay below this in size.
const PRODUCT: i128 = 1 << 31;
/// Fewer than this many sums run, over every trip.
const SUMS: i128 = 1 << 30;

/// Where a value a step reads lies, as the copy's way out learns it.
#[derive(Clone, Copy)]
enum Range {
    /// The same on every trip: from outside the loop, or made in it from such
    /// values without an operation that may abort.
    Exact,
    /// Within `-m..=m`: a `% c` with `m = |c| - 1`.
    Within(i128),
    /// The `k`th source, which the copy records.
    Source(usize),
    /// The loop's index, which every trip adds `1` to: from what it starts
    /// at to what it is on the way out.
    Index,
    /// A checked step: `x op c`, or `c op x` where `first`.
    Step {
        op: ir::BinOp,
        x: ir::ValueId,
        c: ir::ValueId,
        first: bool,
    },
    /// `x / c`, by a constant that is neither `0` nor `-1`.
    Div { x: ir::ValueId, c: ir::ValueId },
    /// A checked `x * y` of two values that each have a range.
    Product { x: ir::ValueId, y: ir::ValueId },
    /// A checked `x + y` or `x - y` of two values that each have a range.
    Pair {
        op: ir::BinOp,
        x: ir::ValueId,
        y: ir::ValueId,
    },
}

/// One loop's copy: what it records and what its ways out test.
struct Plan {
    header: usize,
    /// The one block outside the loop that jumps to its header.
    entry: usize,
    /// The arguments the entry passes the header.
    args: Vec<ir::ValueId>,
    /// The blocks in the loop.
    body: Set<usize>,
    ranges: Map<ir::ValueId, Range>,
    sources: Vec<ir::ValueId>,
    /// The loop's index, and what it starts at.
    index: (ir::ValueId, ir::ValueId),
    /// The checked operations that are steps, which the way out tests.
    steps: Vec<ir::ValueId>,
    /// Each sum's checked operation, and the term it adds.
    sums: Vec<(ir::ValueId, ir::ValueId)>,
    /// What each running total starts at, from the entry.
    starts: Vec<ir::ValueId>,
    /// Each block outside the loop that only the loop jumps to, with the
    /// values from the loop that it and the blocks it dominates read.
    outs: std::collections::BTreeMap<usize, Vec<ir::ValueId>>,
}

struct Loops<'c> {
    code: &'c ir::Code,
    dom: ir::Dominance,
    preds: ir::PerBlock<Vec<ir::BlockId>>,
    /// The instruction defining each value an instruction defines, and its
    /// block.
    defs: Map<ir::ValueId, (usize, &'c ir::Inst)>,
    /// The block each block parameter belongs to, and its position.
    params: Map<ir::ValueId, (usize, usize)>,
    /// The functions the loop may call: each neither aborts nor has an
    /// effect.
    calls: &'c Set<FuncIdx>,
}

impl<'c> Loops<'c> {
    fn new(code: &'c ir::Code, calls: &'c Set<FuncIdx>) -> Self {
        let mut defs = Map::default();
        let mut params = Map::default();
        for (id, block) in code.iter() {
            for (k, p) in block.params.iter().enumerate() {
                params.insert(*p, (id.index(), k));
            }
            for inst in &block.insts {
                for r in inst.results() {
                    defs.insert(*r, (id.index(), inst));
                }
            }
        }
        Loops {
            code,
            dom: ir::dominators(code),
            preds: code.preds(),
            defs,
            params,
            calls,
        }
    }

    fn block(&self, b: usize) -> &'c ir::Block {
        self.code.get(ir::BlockId::at(b))
    }

    /// The instruction defining `v`, where one in the loop does.
    fn inside(&self, body: &Set<usize>, v: ir::ValueId) -> Option<&'c ir::Inst> {
        self.defs
            .get(&v)
            .filter(|(b, _)| body.contains(b))
            .map(|(_, inst)| *inst)
    }

    /// `v`'s value as a constant, where an instruction makes it one.
    fn constant(&self, v: ir::ValueId) -> Option<i128> {
        match self.defs.get(&v) {
            Some((
                _,
                ir::Inst::Const {
                    value: ir::Const::Int { bits, negative },
                    ..
                },
            )) => {
                let m = bits.get() as i128;
                Some(if *negative { m.wrapping_neg() } else { m })
            }
            _ => None,
        }
    }

    /// Whether `v` is the same on every trip: made outside the loop, a
    /// constant, or made in it from such values by an instruction that
    /// neither aborts nor reads memory a trip could change.
    fn invariant(&self, body: &Set<usize>, v: ir::ValueId) -> bool {
        match self.inside(body, v) {
            None => match self.params.get(&v) {
                Some((b, k)) if body.contains(b) => self.passed_back(body, *b, *k),
                _ => true,
            },
            Some(ir::Inst::Const { .. }) => true,
            Some(ir::Inst::GetField { agg, .. } | ir::Inst::ArrayLen { array: agg, .. }) => {
                self.invariant(body, *agg)
            }
            Some(ir::Inst::Binary { op, lhs, rhs, .. }) => {
                !op.may_abort()
                    && !matches!(op, ir::BinOp::DivUnchecked | ir::BinOp::RemUnchecked)
                    && self.invariant(body, *lhs)
                    && self.invariant(body, *rhs)
            }
            Some(_) => false,
        }
    }

    /// Whether the `k`th parameter of `b` heads the loop, and every edge in
    /// the loop that comes back to it passes it unchanged, as a function
    /// that calls itself passes an argument it doesn't change.
    fn passed_back(&self, body: &Set<usize>, b: usize, k: usize) -> bool {
        let p = self.block(b).params.get(k).copied();
        let header = self
            .preds
            .get(ir::BlockId::at(b))
            .iter()
            .any(|q| !body.contains(&q.index()));
        header
            && self
                .preds
                .get(ir::BlockId::at(b))
                .iter()
                .filter(|q| body.contains(&q.index()))
                .all(|q| {
                    self.block(q.index())
                        .term
                        .targets()
                        .filter(|t| t.block.index() == b)
                        .all(|t| t.args.get(k).copied() == p)
                })
    }

    /// Whether `v` is the length (`ArrayLen`) of `array`.
    fn is_len_of(&self, v: ir::ValueId, array: ir::ValueId) -> bool {
        matches!(
            self.defs.get(&v),
            Some((_, ir::Inst::ArrayLen { array: a, .. })) if *a == array
        )
    }

    /// Whether block `b` is dominated by a direct IR bounds check proving
    /// `index < ArrayLen(array)` (so a speculative loop copy cannot read OOB
    /// even if checked arithmetic wraps before loop exit).
    fn bounds_guarded(&self, b: usize, array: ir::ValueId, index: ir::ValueId) -> bool {
        self.code.iter().any(|(d, block)| {
            let d = d.index();
            d != b
                && self.dom.dominates(d, b)
                && matches!(
                    &block.term,
                    ir::Term::Branch { cond, else_, .. }
                        if self.dom.dominates(else_.block.index(), b)
                            && matches!(
                                self.defs.get(cond),
                                Some((
                                    _,
                                    ir::Inst::Binary {
                                        op: ir::BinOp::Ge,
                                        prim: Prim::U64,
                                        lhs,
                                        rhs,
                                        ..
                                    }
                                )) if *lhs == index && self.is_len_of(*rhs, array)
                            )
                )
        })
    }

    /// Whether every instruction in the loop only reads and computes, and
    /// aborts only where a checked `Int` operation would. A list is read
    /// only at the index `counter` or at one from outside the loop, and only
    /// when guarded by a direct IR bounds check so speculative wrapping can
    /// never read out of bounds.
    fn pure(&self, body: &Set<usize>, counter: ir::ValueId) -> bool {
        let safe_divisor =
            |v: &ir::ValueId| self.constant(*v).is_some_and(|c| !(-1..=0).contains(&c));
        let pure_in = |b: usize, inst: &ir::Inst| match inst {
            ir::Inst::Const { .. }
            | ir::Inst::GetField { .. }
            | ir::Inst::GetPayload { .. }
            | ir::Inst::GetTag { .. }
            | ir::Inst::ArrayLen { .. } => true,
            ir::Inst::ArrayGet { array, index, .. } => {
                (*index == counter || self.invariant(body, *index))
                    && self.bounds_guarded(b, *array, *index)
            }
            ir::Inst::Unary { op, .. } => !matches!(op, ir::UnOp::Neg),
            ir::Inst::Call { func, .. } => self.calls.contains(func),
            ir::Inst::Binary {
                op: ir::BinOp::Div | ir::BinOp::Rem,
                prim: Prim::F64,
                ..
            } => true,
            ir::Inst::Binary {
                op:
                    ir::BinOp::Div | ir::BinOp::Rem | ir::BinOp::DivUnchecked | ir::BinOp::RemUnchecked,
                rhs,
                ..
            } => safe_divisor(rhs),
            ir::Inst::Binary { op, prim, .. } => !checked(*op) || *prim == Prim::I64,
            _ => false,
        };
        self.code
            .iter()
            .filter(|(id, _)| body.contains(&id.index()))
            .all(|(id, block)| block.insts.iter().all(|inst| pure_in(id.index(), inst)))
    }

    /// The copy of the loop `h` heads, where it qualifies.
    fn plan(&self, h: usize) -> Option<Plan> {
        let header = ir::BlockId::at(h);
        let preds = self.preds.get(header);
        let latches: Vec<usize> = preds
            .iter()
            .map(|p| p.index())
            .filter(|p| self.dom.dominates(h, *p))
            .collect();
        latches.first()?;
        let mut outside = preds.iter().filter(|p| !self.dom.dominates(h, p.index()));
        let (Some(entry), None) = (outside.next(), outside.next()) else {
            return None;
        };
        let ir::Term::Jump(into) = &self.block(entry.index()).term else {
            return None;
        };
        // The loop: every block that reaches a latch without passing the
        // header.
        let mut body: Set<usize> = [h].into_iter().collect();
        let mut work = latches.clone();
        while let Some(b) = work.pop() {
            let fresh = body.insert(b);
            work.extend(
                self.preds
                    .get(ir::BlockId::at(b))
                    .iter()
                    .map(|p| p.index())
                    .filter(|_| fresh),
            );
        }
        // No loop inside it: the only edge back to a block that dominates its
        // source is to the header.
        let nested = self
            .code
            .iter()
            .filter(|(id, _)| body.contains(&id.index()))
            .any(|(id, b)| {
                b.term.targets().any(|t| {
                    let t = t.block.index();
                    t != h && body.contains(&t) && self.dom.dominates(t, id.index())
                })
            });
        (!nested).then_some(())?;
        let counter = self.counted(h, &body, &latches)?;
        self.pure(&body, counter).then_some(())?;
        let sums = self.sums(h, &body);
        let start = (self.block(h).params.iter().zip(&into.args))
            .find(|(p, _)| **p == counter)
            .map(|(_, a)| *a)?;
        let mut plan = Plan {
            header: h,
            entry: entry.index(),
            args: into.args.clone(),
            body,
            ranges: Map::default(),
            sources: Vec::new(),
            index: (counter, start),
            steps: Vec::new(),
            sums: Vec::new(),
            starts: Vec::new(),
            outs: Default::default(),
        };
        self.outs(&mut plan)?;
        plan.starts = (self.block(h).params.iter().zip(&plan.args))
            .filter(|(p, _)| sums.contains(p))
            .map(|(_, a)| *a)
            .collect();
        let ops: Vec<(ir::ValueId, ir::ValueId, ir::ValueId)> = self
            .code
            .iter()
            .filter(|(id, _)| plan.body.contains(&id.index()))
            .flat_map(|(_, b)| &b.insts)
            .filter_map(|i| match i {
                ir::Inst::Binary {
                    dest, op, lhs, rhs, ..
                } if checked(*op) => Some((*dest, *lhs, *rhs)),
                _ => None,
            })
            .collect();
        ops.first()?;
        for (dest, lhs, rhs) in &ops {
            match (sums.contains(lhs), sums.contains(rhs), sums.contains(dest)) {
                (true, false, true) => self.sum(&mut plan, *dest, *rhs)?,
                (false, true, true) => self.sum(&mut plan, *dest, *lhs)?,
                _ => {
                    self.range(&mut plan, *dest)?;
                    plan.steps.push(*dest);
                }
            }
        }
        Some(plan)
    }

    fn sum(&self, plan: &mut Plan, dest: ir::ValueId, term: ir::ValueId) -> Option<()> {
        self.range(plan, term)?;
        plan.sums.push((dest, term));
        Some(())
    }

    /// The index from the header that one test, in a block every trip runs,
    /// leaves the loop with once it reaches an end from outside the loop,
    /// where every trip adds `1` to it without a check. A step of `1` meets
    /// every end, so the copy ends however its own values wrapped.
    fn counted(&self, h: usize, body: &Set<usize>, latches: &[usize]) -> Option<ir::ValueId> {
        let header = self.block(h);
        let grows = |i: ir::ValueId| {
            header.params.iter().position(|p| *p == i).is_some_and(|k| {
                latches.iter().all(|l| {
                    self.block(*l)
                        .term
                        .targets()
                        .filter(|t| t.block.index() == h)
                        .all(|t| {
                            let step = match t.args.get(k).and_then(|a| self.defs.get(a)) {
                                Some((
                                    _,
                                    ir::Inst::Binary {
                                        op: ir::BinOp::Add,
                                        lhs,
                                        rhs,
                                        ..
                                    },
                                )) => Some((*lhs, self.constant(*rhs))),
                                _ => None,
                            };
                            step == Some((i, Some(1)))
                        })
                })
            })
        };
        let leaves = |b: usize| {
            let ir::Term::Branch { cond, then, else_ } = &self.block(b).term else {
                return None;
            };
            let Some((
                _,
                ir::Inst::Binary {
                    op: ir::BinOp::Ge,
                    prim: Prim::U64 | Prim::I64,
                    lhs,
                    rhs,
                    ..
                },
            )) = self.defs.get(cond)
            else {
                return None;
            };
            let exits = !body.contains(&then.block.index()) && body.contains(&else_.block.index());
            (exits && grows(*lhs) && self.invariant(body, *rhs)).then_some(*lhs)
        };
        (0..self.code.blocks().len())
            .filter(|b| body.contains(b))
            .filter(|b| latches.iter().all(|l| self.dom.dominates(*b, *l)))
            .find_map(leaves)
    }

    /// The running totals: header parameters, block parameters and checked
    /// adds and subtracts in the loop, each read in the loop only by one sum
    /// that adds to it or by an edge that passes it on to another, and each
    /// made only from others.
    fn sums(&self, h: usize, body: &Set<usize>) -> Set<ir::ValueId> {
        let blocks = || {
            self.code
                .iter()
                .filter(|(id, _)| body.contains(&id.index()))
                .map(|(id, b)| (id.index(), b))
        };
        let mut set: Set<ir::ValueId> = Set::default();
        for (_, b) in blocks() {
            set.extend(
                b.params
                    .iter()
                    .filter(|p| self.code.ty_of(**p) == ir::Type::I64)
                    .copied(),
            );
            set.extend(b.insts.iter().filter_map(|i| match i {
                ir::Inst::Binary {
                    dest,
                    op: ir::BinOp::AddChecked | ir::BinOp::SubChecked,
                    ..
                } => Some(*dest),
                _ => None,
            }));
        }
        loop {
            let keeps = |v: &ir::ValueId| -> bool {
                // What makes it: every edge into its block passes one of the
                // set (or, round the loop, itself), or it adds a term to one.
                let made = match (self.params.get(v), self.defs.get(v)) {
                    (Some((b, k)), _) => self.preds.get(ir::BlockId::at(*b)).iter().all(|p| {
                        let from_loop = body.contains(&p.index());
                        self.block(p.index())
                            .term
                            .targets()
                            .filter(|t| t.block.index() == *b)
                            .all(|t| {
                                t.args
                                    .get(*k)
                                    .is_some_and(|a| !from_loop || set.contains(a))
                            })
                            && (from_loop || *b == h)
                    }),
                    (None, Some((_, ir::Inst::Binary { op, lhs, rhs, .. }))) => {
                        set.contains(lhs) || (set.contains(rhs) && *op == ir::BinOp::AddChecked)
                    }
                    _ => false,
                };
                // What reads it: sums in the set and edges to parameters in
                // the set, or ways out of the loop. A test or a return that
                // reads it makes nothing, so nothing of it is in the set.
                let read = blocks().all(|(_, b)| {
                    let mut term = Vec::new();
                    b.term.operands(&mut term);
                    let insts = b.insts.iter().map(|i| {
                        let mut ops = Vec::new();
                        i.operands(&mut ops);
                        (ops, i.results().first().copied())
                    });
                    let edges = b
                        .term
                        .targets()
                        .filter(|t| body.contains(&t.block.index()))
                        .flat_map(|t| {
                            let to = self.block(t.block.index());
                            t.args
                                .iter()
                                .zip(&to.params)
                                .map(|(a, p)| (vec![*a], Some(*p)))
                        });
                    insts.chain(edges).chain([(term, None)]).all(|(ops, made)| {
                        !ops.contains(v) || made.is_some_and(|d| set.contains(&d))
                    })
                });
                made && read
            };
            let before = set.len();
            let kept: Set<ir::ValueId> = set.iter().copied().filter(|v| keeps(v)).collect();
            set = kept;
            if set.len() == before {
                return set;
            }
        }
    }

    /// Records in `plan` which block outside the loop takes each value from
    /// the loop read outside it; `None` where a block that the loop doesn't
    /// lead to alone reads one.
    fn outs(&self, plan: &mut Plan) -> Option<()> {
        let body = &plan.body;
        let ours = |v: &ir::ValueId| {
            let at = self.params.get(v).map(|(b, _)| *b);
            at.or(self.defs.get(v).map(|(b, _)| *b))
                .is_some_and(|b| body.contains(&b))
        };
        let only_ours = |t: usize| {
            let preds = self.preds.get(ir::BlockId::at(t));
            !preds.is_empty() && preds.iter().all(|p| body.contains(&p.index()))
        };
        for (id, block) in self
            .code
            .iter()
            .filter(|(id, _)| !body.contains(&id.index()))
        {
            let mut read = Vec::new();
            for inst in &block.insts {
                inst.operands(&mut read);
            }
            block.term.operands(&mut read);
            read.extend(block.term.targets().flat_map(|t| t.args.iter().copied()));
            for v in read.into_iter().filter(ours) {
                let t = (0..self.code.blocks().len()).find(|t| {
                    !body.contains(t) && self.dom.dominates(*t, id.index()) && only_ours(*t)
                })?;
                let vs = plan.outs.entry(t).or_default();
                if !vs.contains(&v) {
                    vs.push(v);
                }
            }
        }
        Some(())
    }

    /// Where `v` lies, recorded in `plan`; `None` where no chain of steps
    /// reaches it.
    fn range(&self, plan: &mut Plan, v: ir::ValueId) -> Option<Range> {
        if let Some(r) = plan.ranges.get(&v) {
            return Some(*r);
        }
        let body = &plan.body;
        let invariant = |x: &ir::ValueId| self.invariant(body, *x);
        let r = match self.inside(body, v) {
            _ if invariant(&v) => Range::Exact,
            _ if v == plan.index.0 => Range::Index,
            Some(ir::Inst::Binary {
                op: ir::BinOp::Rem,
                prim: Prim::I64,
                rhs,
                ..
            }) => Range::Within(self.constant(*rhs)?.abs().saturating_sub(1)),
            Some(ir::Inst::Binary {
                op: ir::BinOp::Div,
                prim: Prim::I64,
                lhs,
                rhs,
                ..
            }) => {
                self.range(plan, *lhs)?;
                Range::Div { x: *lhs, c: *rhs }
            }
            Some(ir::Inst::Binary {
                op: op @ (ir::BinOp::AddChecked | ir::BinOp::SubChecked | ir::BinOp::MulChecked),
                lhs,
                rhs,
                ..
            }) => {
                let (x, c, first) = match (*op, invariant(lhs), invariant(rhs)) {
                    (ir::BinOp::MulChecked, _, _) => {
                        match (self.constant(*lhs), self.constant(*rhs)) {
                            (_, Some(_)) => (*lhs, *rhs, false),
                            (Some(_), None) => (*rhs, *lhs, false),
                            (None, None) => {
                                self.range(plan, *lhs)?;
                                self.range(plan, *rhs)?;
                                let r = Range::Product { x: *lhs, y: *rhs };
                                plan.ranges.insert(v, r);
                                return Some(r);
                            }
                        }
                    }
                    (_, _, true) => (*lhs, *rhs, false),
                    (_, true, false) => (*rhs, *lhs, *op == ir::BinOp::SubChecked),
                    _ => {
                        self.range(plan, *lhs)?;
                        self.range(plan, *rhs)?;
                        let r = Range::Pair {
                            op: *op,
                            x: *lhs,
                            y: *rhs,
                        };
                        plan.ranges.insert(v, r);
                        return Some(r);
                    }
                };
                self.range(plan, x)?;
                Range::Step {
                    op: *op,
                    x,
                    c,
                    first,
                }
            }
            _ => {
                plan.sources.push(v);
                Range::Source(plan.sources.len().saturating_sub(1))
            }
        };
        plan.ranges.insert(v, r);
        Some(r)
    }

    /// `plan` carried out on a copy of the code.
    fn apply(&self, plan: &Plan) -> ir::Code {
        let mut code = self.code.clone();
        let h = plan.header;
        let mut looped: Vec<usize> = plan.body.iter().copied().collect();
        looped.sort_unstable();
        // The blocks the loop leads to read its values through parameters of
        // their own, which each way out passes.
        for (t, vs) in &plan.outs {
            let fresh: Vec<ir::ValueId> =
                vs.iter().map(|v| code.value(self.code.ty_of(*v))).collect();
            code.get_mut(ir::BlockId::at(*t)).params.extend(&fresh);
            let swap: Map<ir::ValueId, ir::ValueId> =
                vs.iter().copied().zip(fresh.iter().copied()).collect();
            let below = (0..self.code.blocks().len()).filter(|y| self.dom.dominates(*t, *y));
            for y in below {
                let block = code.get_mut(ir::BlockId::at(y));
                let to = |v: &mut ir::ValueId| *v = swap.get(v).copied().unwrap_or(*v);
                for inst in &mut block.insts {
                    inst.operands_mut(to);
                }
                term_operands(&mut block.term, to);
                for target in block.term.targets_mut() {
                    target.args.iter_mut().for_each(to);
                }
            }
        }
        let passes = |t: usize| plan.outs.get(&t).map_or(&[][..], |vs| &vs[..]);
        for b in &looped {
            for target in code.get_mut(ir::BlockId::at(*b)).term.targets_mut() {
                target.args.extend(passes(target.block.index()));
            }
        }
        // What the copy carries round the loop: its trips, then each source's
        // lowest and highest value.
        let carried = plan.sources.len().saturating_mul(2).saturating_add(1);
        let copies: Vec<ir::BlockId> = looped
            .iter()
            .map(|b| {
                let types: Vec<ir::Type> = self
                    .block(*b)
                    .params
                    .iter()
                    .map(|p| self.code.ty_of(*p))
                    .chain(std::iter::repeat_n(ir::Type::I64, carried))
                    .collect();
                code.block(&types)
            })
            .collect();
        let blocks: Map<usize, ir::BlockId> =
            looped.iter().copied().zip(copies.iter().copied()).collect();
        let mut values: Map<ir::ValueId, ir::ValueId> = Map::default();
        for (b, copy) in looped.iter().zip(&copies) {
            let from = self.block(*b);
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
        let rename = |v: ir::ValueId| values.get(&v).copied().unwrap_or(v);
        // The way back to the loop as written, from its start.
        let again = code.block(&[]);
        code.get_mut(again).term =
            ir::Term::Jump(ir::Target::new(ir::BlockId::at(h), plan.args.clone()));
        let source_at: Map<ir::ValueId, usize> = plan
            .sources
            .iter()
            .enumerate()
            .map(|(k, v)| (*v, k))
            .collect();
        let record = |out: &mut Out, state: &mut State, v: ir::ValueId| {
            if let Some(k) = source_at.get(&v) {
                let v = rename(v);
                let [low, high] = state.bounds.get_mut(*k).or_ice("each source has bounds");
                *low = out.toward(ir::BinOp::Lt, v, *low);
                *high = out.toward(ir::BinOp::Gt, v, *high);
            }
        };
        for (b, copy) in looped.iter().zip(&copies) {
            let from = self.block(*b);
            let params = code.get(*copy).params.clone();
            let mut out = Out {
                code: &mut code,
                insts: Vec::new(),
            };
            let mut state = State::read(
                params
                    .get(from.params.len()..)
                    .or_ice("a copy's block carries the state"),
            );
            if *b == h {
                let one = out.int(1);
                state.trips = out.binary(ir::BinOp::Add, Prim::I64, state.trips, one);
            }
            for p in &from.params {
                record(&mut out, &mut state, *p);
            }
            for inst in &from.insts {
                let made = inst.results().first().copied();
                let mut inst = inst.clone();
                inst.operands_mut(|v| *v = rename(*v));
                inst.results_mut().into_iter().for_each(|r| *r = rename(*r));
                if let ir::Inst::Binary { op, .. } = &mut inst {
                    *op = wrapping(*op);
                }
                out.insts.push(inst);
                made.into_iter()
                    .for_each(|v| record(&mut out, &mut state, v));
            }
            let insts = out.insts;
            let mut term = from.term.clone();
            term_operands(&mut term, |v| *v = rename(*v));
            for t in term.targets_mut() {
                t.args.extend(passes(t.block.index()));
                t.args.iter_mut().for_each(|a| *a = rename(*a));
                match blocks.get(&t.block.index()) {
                    Some(copy) => {
                        t.block = *copy;
                        t.args.extend(state.values());
                    }
                    None => {
                        let way_out = std::mem::replace(t, ir::Target::to(again));
                        *t = ir::Target::to(
                            self.way_out(plan, &mut code, &state, &rename, way_out, again),
                        );
                    }
                }
            }
            let to = code.get_mut(*copy);
            to.insts = insts;
            to.term = term;
        }
        // The entry jumps to the copy, with nothing recorded yet.
        let mut out = Out {
            code: &mut code,
            insts: Vec::new(),
        };
        let start = [out.int(0), out.int(MAX), out.int(MIN)];
        let state = State {
            trips: start[0],
            bounds: plan.sources.iter().map(|_| [start[1], start[2]]).collect(),
        };
        let insts = out.insts;
        let block = code.get_mut(ir::BlockId::at(plan.entry));
        block.insts.extend(insts);
        block.term = ir::Term::Jump(ir::Target::new(
            blocks.get(&h).copied().or_ice("a loop's header is in it"),
            plan.args.iter().copied().chain(state.values()).collect(),
        ));
        code
    }

    /// A block that tests what the copy recorded on its way out to `to`, and
    /// goes there when nothing left `Int`, or `again` when something may
    /// have.
    fn way_out(
        &self,
        plan: &Plan,
        code: &mut ir::Code,
        state: &State,
        rename: &dyn Fn(ir::ValueId) -> ir::ValueId,
        to: ir::Target,
        again: ir::BlockId,
    ) -> ir::BlockId {
        let block = code.block(&[]);
        let mut out = Out {
            code,
            insts: Vec::new(),
        };
        let mut test = Test {
            loops: self,
            plan,
            state,
            rename,
            ends: Map::default(),
            bad: out.flag(false),
        };
        for v in &plan.steps {
            test.ends(&mut out, *v);
        }
        for (_, term) in &plan.sums {
            let (a, b, seen) = test.ends(&mut out, *term);
            let big = [a, b].map(|e| out.beyond(e, TERM));
            let big = out.binary(ir::BinOp::BitOr, Prim::Bool, big[0], big[1]);
            test.flag(&mut out, big, seen);
        }
        for p in &plan.starts {
            let big = out.beyond(*p, START);
            test.flag(&mut out, big, None);
        }
        if let Some(most) = SUMS.checked_div(plan.sums.len() as i128) {
            let most = out.int(most);
            let long = out.binary(ir::BinOp::Ge, Prim::I64, state.trips, most);
            test.flag(&mut out, long, None);
        }
        let bad = test.bad;
        let insts = out.insts;
        let at = code.get_mut(block);
        at.insts = insts;
        at.term = ir::Term::Branch {
            cond: bad,
            then: ir::Target::to(again),
            else_: to,
        };
        block
    }
}

/// The test at one way out: each value's ends, and whether anything left
/// `Int`.
struct Test<'a, 'c> {
    loops: &'a Loops<'c>,
    plan: &'a Plan,
    state: &'a State,
    rename: &'a dyn Fn(ir::ValueId) -> ir::ValueId,
    /// Each value's two ends, and whether the source under it was seen.
    ends: Map<ir::ValueId, (ir::ValueId, ir::ValueId, Option<ir::ValueId>)>,
    bad: ir::ValueId,
}

impl Test<'_, '_> {
    /// `bad |= flag`, where the source under it was `seen`.
    fn flag(&mut self, out: &mut Out, flag: ir::ValueId, seen: Option<ir::ValueId>) {
        let flag = match seen {
            Some(s) => out.binary(ir::BinOp::BitAnd, Prim::Bool, flag, s),
            None => flag,
        };
        self.bad = out.binary(ir::BinOp::BitOr, Prim::Bool, self.bad, flag);
    }

    /// `v`'s value here: the copy's own where it comes from outside the
    /// loop, otherwise made again from such values.
    fn value(&mut self, out: &mut Out, v: ir::ValueId) -> ir::ValueId {
        let Some(inst) = self.loops.inside(&self.plan.body, v) else {
            return (self.rename)(v);
        };
        let mut inst = inst.clone();
        let mut ops = Vec::new();
        inst.operands(&mut ops);
        let fresh: Map<ir::ValueId, ir::ValueId> =
            ops.iter().map(|o| (*o, self.value(out, *o))).collect();
        inst.operands_mut(|o| *o = fresh.get(o).copied().unwrap_or(*o));
        let dest = out.code.value(self.loops.code.ty_of(v));
        inst.results_mut().into_iter().for_each(|r| *r = dest);
        out.insts.push(inst);
        dest
    }

    /// `v`'s two ends, testing each step on the way.
    fn ends(
        &mut self,
        out: &mut Out,
        v: ir::ValueId,
    ) -> (ir::ValueId, ir::ValueId, Option<ir::ValueId>) {
        if let Some(e) = self.ends.get(&v) {
            return *e;
        }
        let e = match self
            .plan
            .ranges
            .get(&v)
            .copied()
            .or_ice("a deferred value has a range")
        {
            Range::Exact => {
                let x = self.value(out, v);
                (x, x, None)
            }
            Range::Within(m) => (out.int(m.wrapping_neg()), out.int(m), None),
            // Every value from the start to here, and here itself, which the
            // way out by the test is one past the last trip's.
            Range::Index => {
                let (index, start) = self.plan.index;
                ((self.rename)(start), (self.rename)(index), None)
            }
            Range::Source(k) => {
                let [low, high] = *self.state.bounds.get(k).or_ice("each source has bounds");
                let seen = out.binary(ir::BinOp::Le, Prim::I64, low, high);
                (low, high, Some(seen))
            }
            Range::Div { x, c } => {
                let (a, b, seen) = self.ends(out, x);
                let c = self.value(out, c);
                let a = out.binary(ir::BinOp::Div, Prim::I64, a, c);
                let b = out.binary(ir::BinOp::Div, Prim::I64, b, c);
                (a, b, seen)
            }
            // Each end below `2^31` in size, so no product passes `2^62`, and
            // the lowest and highest of the four corners.
            Range::Product { x, y } => {
                let (a, b, sx) = self.ends(out, x);
                let (c, d, sy) = self.ends(out, y);
                let seen = out.both(sx, sy);
                let big = [a, b, c, d].map(|e| out.beyond(e, PRODUCT));
                let big = big
                    .into_iter()
                    .reduce(|p, q| out.binary(ir::BinOp::BitOr, Prim::Bool, p, q))
                    .or_ice("a product has four ends");
                self.flag(out, big, seen);
                let corners = [(a, c), (a, d), (b, c), (b, d)]
                    .map(|(p, q)| out.binary(ir::BinOp::Mul, Prim::I64, p, q));
                let [first, rest @ ..] = corners;
                let (low, high) = rest.into_iter().fold((first, first), |(l, h), p| {
                    (
                        out.toward(ir::BinOp::Lt, p, l),
                        out.toward(ir::BinOp::Gt, p, h),
                    )
                });
                (low, high, seen)
            }
            // The lowest of one side with the lowest of the other, or with
            // its highest where the other is taken away, and so on.
            Range::Pair { op, x, y } => {
                let (a, b, sx) = self.ends(out, x);
                let (c, d, sy) = self.ends(out, y);
                let seen = out.both(sx, sy);
                let [lx, hx, ly, hy] = [(a, b, ir::BinOp::Lt), (a, b, ir::BinOp::Gt)]
                    .into_iter()
                    .chain([(c, d, ir::BinOp::Lt), (c, d, ir::BinOp::Gt)])
                    .map(|(p, q, o)| out.toward(o, p, q))
                    .collect::<Vec<_>>()
                    .try_into()
                    .ok()
                    .or_ice("a pair has four ends");
                let (low, high) = match op {
                    ir::BinOp::SubChecked => ((lx, hy), (hx, ly)),
                    _ => ((lx, ly), (hx, hy)),
                };
                let [(ra, fa), (rb, fb)] =
                    [low, high].map(|(p, q)| out.step(op, p, q, None, false));
                let over = out.binary(ir::BinOp::BitOr, Prim::Bool, fa, fb);
                self.flag(out, over, seen);
                (ra, rb, seen)
            }
            Range::Step { op, x, c, first } => {
                let (a, b, seen) = self.ends(out, x);
                let cv = self.loops.constant(c);
                let c = self.value(out, c);
                let [(ra, fa), (rb, fb)] = [a, b].map(|e| out.step(op, e, c, cv, first));
                let over = out.binary(ir::BinOp::BitOr, Prim::Bool, fa, fb);
                self.flag(out, over, seen);
                (ra, rb, seen)
            }
        };
        self.ends.insert(v, e);
        e
    }
}

/// What a block of the copy carries: its trips so far, and each source's
/// lowest and highest value, which start at `Int`'s largest and smallest.
struct State {
    trips: ir::ValueId,
    bounds: Vec<[ir::ValueId; 2]>,
}

impl State {
    /// The state a block's trailing parameters carry.
    fn read(values: &[ir::ValueId]) -> State {
        let (trips, bounds) = values
            .split_first()
            .or_ice("a copy's block carries its trips");
        State {
            trips: *trips,
            bounds: bounds.as_chunks::<2>().0.to_vec(),
        }
    }

    /// The values an edge passes on, in [`State::read`]'s order.
    fn values(&self) -> impl Iterator<Item = ir::ValueId> + '_ {
        std::iter::once(self.trips).chain(self.bounds.iter().flatten().copied())
    }
}

/// Instructions being written, minting their values in `code`.
struct Out<'a> {
    code: &'a mut ir::Code,
    insts: Vec<ir::Inst>,
}

impl Out<'_> {
    fn int(&mut self, v: i128) -> ir::ValueId {
        let dest = self.code.value(ir::Type::I64);
        self.insts.push(ir::Inst::Const {
            dest,
            value: ir::Const::Int {
                bits: Magnitude::new(v.unsigned_abs()),
                negative: v < 0,
            },
        });
        dest
    }

    /// Whether the sources under both sides were seen.
    fn both(&mut self, x: Option<ir::ValueId>, y: Option<ir::ValueId>) -> Option<ir::ValueId> {
        match (x, y) {
            (Some(p), Some(q)) => Some(self.binary(ir::BinOp::BitAnd, Prim::Bool, p, q)),
            (p, q) => p.or(q),
        }
    }

    fn flag(&mut self, v: bool) -> ir::ValueId {
        let dest = self.code.value(ir::Type::I1);
        self.insts.push(ir::Inst::Const {
            dest,
            value: ir::Const::Bool(v),
        });
        dest
    }

    fn binary(
        &mut self,
        op: ir::BinOp,
        prim: Prim,
        lhs: ir::ValueId,
        rhs: ir::ValueId,
    ) -> ir::ValueId {
        let ty = match op.is_comparison() || prim == Prim::Bool {
            true => ir::Type::I1,
            false => ir::Type::I64,
        };
        let dest = self.code.value(ty);
        self.insts.push(ir::Inst::Binary {
            dest,
            op,
            prim,
            lhs,
            rhs,
            site: ir::Site::NONE,
        });
        dest
    }

    /// Whether `v` lies outside `-bound..bound`: `v + bound` read unsigned
    /// is past `2 * bound`.
    fn beyond(&mut self, v: ir::ValueId, bound: i128) -> ir::ValueId {
        let bound_v = self.int(bound);
        let shifted = self.binary(ir::BinOp::Add, Prim::I64, v, bound_v);
        let limit = self.int(bound.saturating_mul(2));
        self.binary(ir::BinOp::Ge, Prim::U64, shifted, limit)
    }

    /// `v` where `v op toward`, otherwise `toward`, without a branch:
    /// `toward + (v - toward) * (v op toward)`, which LLVM reads as a
    /// minimum or a maximum.
    fn toward(&mut self, op: ir::BinOp, v: ir::ValueId, toward: ir::ValueId) -> ir::ValueId {
        let past = self.binary(op, Prim::I64, v, toward);
        let one = self.code.value(ir::Type::I64);
        self.insts.push(ir::Inst::Unary {
            dest: one,
            op: ir::UnOp::FromBool,
            prim: Scalar::Bool,
            arg: past,
            site: ir::Site::NONE,
        });
        let gap = self.binary(ir::BinOp::Sub, Prim::I64, v, toward);
        let moved = self.binary(ir::BinOp::Mul, Prim::I64, gap, one);
        self.binary(ir::BinOp::Add, Prim::I64, toward, moved)
    }

    /// One step at one end `e`, wrapping, and whether it left `Int`. `cv` is
    /// `c` as a constant, which a `*` always has.
    fn step(
        &mut self,
        op: ir::BinOp,
        e: ir::ValueId,
        c: ir::ValueId,
        cv: Option<i128>,
        first: bool,
    ) -> (ir::ValueId, ir::ValueId) {
        let zero = self.int(0);
        let (l, r) = match first {
            true => (c, e),
            false => (e, c),
        };
        let result = self.binary(wrapping(op), Prim::I64, l, r);
        let over = match op {
            // Signs alike going in, and the answer's differs.
            ir::BinOp::AddChecked => {
                let a = self.binary(ir::BinOp::BitXor, Prim::I64, l, result);
                let b = self.binary(ir::BinOp::BitXor, Prim::I64, r, result);
                let both = self.binary(ir::BinOp::BitAnd, Prim::I64, a, b);
                self.binary(ir::BinOp::Lt, Prim::I64, both, zero)
            }
            // Signs unlike going in, and the answer's differs from the first.
            ir::BinOp::SubChecked => {
                let a = self.binary(ir::BinOp::BitXor, Prim::I64, l, r);
                let b = self.binary(ir::BinOp::BitXor, Prim::I64, l, result);
                let both = self.binary(ir::BinOp::BitAnd, Prim::I64, a, b);
                self.binary(ir::BinOp::Lt, Prim::I64, both, zero)
            }
            // Outside the range whose products by the constant fit.
            _ => {
                let (low, high) = fits(cv.unwrap_or(1));
                let low = self.int(low);
                let high = self.int(high);
                let under = self.binary(ir::BinOp::Lt, Prim::I64, e, low);
                let over = self.binary(ir::BinOp::Gt, Prim::I64, e, high);
                self.binary(ir::BinOp::BitOr, Prim::Bool, under, over)
            }
        };
        (result, over)
    }
}

/// The values `x` for which `x * c` fits in `Int`.
fn fits(c: i128) -> (i128, i128) {
    let d = c.unsigned_abs().max(1) as i128;
    let (top, bottom) = match c < 0 {
        true => (-MIN, -MAX),
        false => (MAX, MIN),
    };
    let high = top.div_euclid(d).min(MAX);
    let low = bottom.wrapping_neg().div_euclid(d).wrapping_neg().max(MIN);
    (low, high)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A product by a constant fits exactly inside the range `fits`
    /// answers**, at both its ends, for constants of either sign. An end
    /// that is `Int`'s own has no `Int` past it to check.
    #[test]
    fn products_fit_exactly_inside_their_range() {
        for c in [-7i128, -3, -2, -1, 1, 2, 3, 7, 1 << 40] {
            let (low, high) = fits(c);
            let ints = [
                (low, true),
                (high, true),
                (low - 1, false),
                (high + 1, false),
            ];
            for (x, fit) in ints.into_iter().filter(|(x, _)| (MIN..=MAX).contains(x)) {
                let p = x * c;
                assert_eq!((MIN..=MAX).contains(&p), fit, "{x} * {c}");
            }
        }
        assert_eq!(fits(0), (MIN, MAX));
    }
}
