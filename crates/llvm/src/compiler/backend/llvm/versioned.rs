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
//! Only the LLVM backend asks, so only release builds carry the copy.

use crate::compiler::middle::ir;
use crate::compiler::semantics::typed::Magnitude;
use crate::compiler::semantics::types::Prim;
use crate::diagnostics::Invariant;
use crate::hash::{Map, Set};

/// A function with a loop versioned.
pub(super) struct Versioned {
    pub(super) code: ir::Code,
    /// The divisions and remainders in the copy whose divisor is at least `1`,
    /// by their result: neither can abort.
    pub(super) divisors: Set<ir::ValueId>,
}

/// The highest start a countdown's copy takes: below it, `i * i` fits `Int`.
const COUNT_LIMIT: u64 = 1 << 31;

/// `code` with its first loop that qualifies versioned, or `None` where none
/// does. `replaced` answers the list a `replaceAt` reads.
pub(super) fn version(
    code: &ir::Code,
    replaced: impl Fn(&ir::Inst) -> Option<ir::ValueId>,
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
    /// The start of `lo`, and of `hi`.
    lo0: ir::ValueId,
    hi0: ir::ValueId,
    /// Each list's length at the loop's entry, and whether `hi` indexes it.
    lens: Vec<(ir::ValueId, bool)>,
    /// A countdown's index, with the first block past its guard.
    down: Option<(ir::ValueId, usize)>,
}

/// The indices a loop's guard compares.
enum Shape {
    /// `lo < hi` past the guard.
    Pair(ir::ValueId, ir::ValueId),
    /// `0 < i` past the guard.
    Down(ir::ValueId),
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
                    .map(|t| &t.args[..])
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
        // `lo < hi`, or `0 < i`, on the edge to `past`.
        let (shape, past) = match op {
            ir::BinOp::Eq if zero(rhs) => (Shape::Down(*lhs), else_),
            ir::BinOp::Ne if zero(rhs) => (Shape::Down(*lhs), then),
            ir::BinOp::Lt => (Shape::Pair(*lhs, *rhs), then),
            ir::BinOp::Ge => (Shape::Pair(*lhs, *rhs), else_),
            ir::BinOp::Gt => (Shape::Pair(*rhs, *lhs), then),
            ir::BinOp::Le => (Shape::Pair(*rhs, *lhs), else_),
            _ => return None,
        };
        let shape = match shape {
            Shape::Pair(lo, hi) if zero(&lo) => Shape::Down(hi),
            shape => shape,
        };
        let past = past.block.index();
        if self.preds.get(ir::BlockId::at(past)).len() != 1 {
            return None;
        }
        let up = [ir::BinOp::AddChecked, ir::BinOp::Add];
        let down = [ir::BinOp::SubChecked, ir::BinOp::Sub];
        let one = |v: ir::ValueId| self.constant(v) == Some(1);
        // The start of each end, and whether an index is `hi` or `lo`; a
        // countdown's `lo` is `i - 1`, so `hi0 <= len` keeps it in bounds.
        let (lo0, hi0, indexes): (_, _, Box<dyn Fn(ir::ValueId) -> Option<bool>>) = match shape {
            Shape::Pair(lo, hi) => (
                self.start(h, &into.args, lo, up, |v| self.non_negative(v))?,
                self.start(h, &into.args, hi, down, |v| self.non_negative(v))?,
                Box::new(move |index| {
                    (index == hi)
                        .then_some(true)
                        .or((index == lo).then_some(false))
                }),
            ),
            Shape::Down(i) => {
                let i0 = self.start(h, &into.args, i, down, one)?;
                (
                    i0,
                    i0,
                    Box::new(move |index| {
                        (index == i)
                            .then_some(true)
                            .or(self.stepped(index, i, down, one).then_some(false))
                    }),
                )
            }
        };
        let mut checks = Vec::new();
        let mut lens = Vec::new();
        for (id, block) in self.code.iter() {
            let ir::Term::Branch { cond, .. } = &block.term else {
                continue;
            };
            let Some(ir::Inst::Binary {
                op: ir::BinOp::Ge,
                prim: Prim::U64,
                lhs: index,
                rhs: len,
                ..
            }) = self.inst(*cond)
            else {
                continue;
            };
            let Some(ir::Inst::ArrayLen { array, .. }) = self.inst(*len) else {
                continue;
            };
            let Some(by_hi) = indexes(*index) else {
                continue;
            };
            if !self.dom.dominates(past, id.index()) {
                continue;
            }
            let Some(len0) = self.entry_len_of(h, &into.args, *array) else {
                continue;
            };
            checks.push(id.index());
            lens.push((len0, by_hi));
        }
        lens.sort_unstable_by_key(|(v, by_hi)| (v.index(), *by_hi));
        lens.dedup();
        (!checks.is_empty()).then_some(Plan {
            header: h,
            entry: entry.index(),
            args: into.args.clone(),
            checks,
            lo0,
            hi0,
            lens,
            down: match shape {
                Shape::Down(i) => Some((i, past)),
                Shape::Pair(..) => None,
            },
        })
    }

    /// For a countdown with index `i`, between `1` and [`COUNT_LIMIT`] in
    /// every block past its guard: each checked operation there whose answer
    /// stays inside `Int` with the operation it can be instead, and each
    /// division or remainder by a value at least `1`.
    fn counted(
        &self,
        i: ir::ValueId,
        past: usize,
    ) -> (Map<ir::ValueId, ir::BinOp>, Set<ir::ValueId>) {
        let limit = i128::from(COUNT_LIMIT);
        let mut range: Map<ir::ValueId, (i128, i128)> = Map::default();
        range.insert(i, (1, limit.saturating_sub(1)));
        let mut plain = Map::default();
        let mut divisors = Set::default();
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
                let of = |v: &ir::ValueId| {
                    (range.get(v).copied()).or_else(|| self.constant(*v).map(|c| (c, c)))
                };
                if range.contains_key(dest) {
                    continue;
                }
                if let (ir::BinOp::Div | ir::BinOp::Rem, Some((low, _))) = (op, of(rhs)) {
                    if low >= 1 {
                        divisors.insert(*dest);
                    }
                    continue;
                }
                let (Some((a, b)), Some((c, d))) = (of(lhs), of(rhs)) else {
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
                if ends.iter().all(|v| fits(*v)) {
                    range.insert(*dest, (ends[0], ends[1]));
                    plain.insert(*dest, to);
                }
            }
            if range.len() == known {
                break;
            }
        }
        (plain, divisors)
    }

    /// `plan` carried out on a copy of the code.
    fn apply(&self, plan: &Plan) -> Versioned {
        let mut code = self.code.clone();
        let region: Vec<usize> = (0..code.blocks().len())
            .filter(|b| self.dom.dominates(plan.header, *b))
            .collect();
        // The test, at the end of the entry block.
        let mut test = Vec::new();
        let mut emit = |code: &mut ir::Code, ty: ir::Type, f: &dyn Fn(ir::ValueId) -> ir::Inst| {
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
        let zero = emit(&mut code, ir::Type::I64, &|dest| ir::Inst::Const {
            dest,
            value: ir::Const::Int {
                bits: Magnitude::new(0),
                negative: false,
            },
        });
        let mut all = emit(
            &mut code,
            ir::Type::I1,
            &compare(ir::BinOp::Ge, Prim::I64, plan.lo0, zero),
        );
        for (xs, by_hi) in &plan.lens {
            let len = emit(&mut code, ir::Type::I64, &|dest| ir::Inst::ArrayLen {
                dest,
                array: *xs,
            });
            let op = if *by_hi { ir::BinOp::Lt } else { ir::BinOp::Le };
            let fits = emit(
                &mut code,
                ir::Type::I1,
                &compare(op, Prim::I64, plan.hi0, len),
            );
            all = emit(
                &mut code,
                ir::Type::I1,
                &compare(ir::BinOp::BitAnd, Prim::Bool, all, fits),
            );
        }
        let (plain, divisors) = match plan.down {
            Some((i, past)) => {
                let limit = emit(&mut code, ir::Type::I64, &|dest| ir::Inst::Const {
                    dest,
                    value: ir::Const::Int {
                        bits: Magnitude::new(u128::from(COUNT_LIMIT)),
                        negative: false,
                    },
                });
                let below = emit(
                    &mut code,
                    ir::Type::I1,
                    &compare(ir::BinOp::Lt, Prim::I64, plan.hi0, limit),
                );
                all = emit(
                    &mut code,
                    ir::Type::I1,
                    &compare(ir::BinOp::BitAnd, Prim::Bool, all, below),
                );
                self.counted(i, past)
            }
            None => (Map::default(), Set::default()),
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
        let divisors = (divisors.iter())
            .filter_map(|d| values.get(d).copied())
            .collect();
        Versioned { code, divisors }
    }
}
