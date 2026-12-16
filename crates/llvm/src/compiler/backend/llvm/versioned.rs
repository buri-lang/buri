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
    /// The start of `lo`, which the test asks to be at least `0`.
    lo0: ir::ValueId,
    /// Each list's length at the loop's entry, with the end that must stay
    /// below it (`Ends::below`) or at most reach it.
    lens: Vec<(Entry, Ends, bool)>,
    /// Starts the test asks to be below a constant.
    below: Vec<(ir::ValueId, i128)>,
    /// A counted index with its range past the guard, and the first block
    /// past it.
    counted: Option<(ir::ValueId, (i128, i128), usize)>,
}

/// A list's value at a loop's entry: a value the entry passes the header, or
/// fields read out of one, innermost first.
#[derive(Clone)]
struct Entry {
    arg: ir::ValueId,
    fields: Vec<ir::Inst>,
}

impl Entry {
    /// What tells two entries apart.
    fn key(&self) -> (usize, Vec<usize>) {
        let fields = (self.fields.iter())
            .map(|f| match f {
                ir::Inst::GetField { field, .. } => field.index(),
                _ => usize::MAX,
            })
            .collect();
        (self.arg.index(), fields)
    }
}

/// An end an index stays inside.
#[derive(Clone, Copy, PartialEq)]
enum Ends {
    /// A value from before the loop.
    Value(ir::ValueId),
    /// A constant.
    Const(i128),
}

/// The end an index stays below (`true`) or at most reaches, where it is one
/// the plan bounds.
type EndOf<'a> = Box<dyn Fn(ir::ValueId) -> Option<(Ends, bool)> + 'a>;

/// What [`Loops::counted`] learns past a guard.
struct Counts {
    /// Each checked operation whose answer stays inside `Int`, with the
    /// operation it can be instead.
    plain: Map<ir::ValueId, ir::BinOp>,
    /// Each division or remainder by a value at least `1`.
    divisors: Set<ir::ValueId>,
    /// The range of each value read from the index.
    ranges: Map<ir::ValueId, (i128, i128)>,
}

/// The indices a loop's guard compares.
enum Shape {
    /// `lo < hi` past the guard.
    Pair(ir::ValueId, ir::ValueId),
    /// `0 < i` past the guard.
    Down(ir::ValueId),
    /// `i < k` past the guard, for a constant `k`.
    Up(ir::ValueId, i128),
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
        // A constant an index counts up to.
        let limit = |v: &ir::ValueId| {
            self.constant(*v)
                .filter(|k| (1..=i128::from(COUNT_LIMIT)).contains(k))
        };
        // `lo < hi`, `0 < i` or `i < k`, on the edge to `past`.
        let (shape, past) = match op {
            ir::BinOp::Eq if zero(rhs) => (Shape::Down(*lhs), else_),
            ir::BinOp::Ne if zero(rhs) => (Shape::Down(*lhs), then),
            ir::BinOp::Eq => (Shape::Up(*lhs, limit(rhs)?), else_),
            ir::BinOp::Ne => (Shape::Up(*lhs, limit(rhs)?), then),
            ir::BinOp::Lt => (Shape::Pair(*lhs, *rhs), then),
            ir::BinOp::Ge => (Shape::Pair(*lhs, *rhs), else_),
            ir::BinOp::Gt => (Shape::Pair(*rhs, *lhs), then),
            ir::BinOp::Le => (Shape::Pair(*rhs, *lhs), else_),
            _ => return None,
        };
        let shape = match shape {
            Shape::Pair(lo, hi) if zero(&lo) => Shape::Down(hi),
            Shape::Pair(lo, hi) => match limit(&hi) {
                Some(k) => Shape::Up(lo, k),
                None => Shape::Pair(lo, hi),
            },
            shape => shape,
        };
        let past = past.block.index();
        if self.preds.get(ir::BlockId::at(past)).len() != 1 {
            return None;
        }
        let up = [ir::BinOp::AddChecked, ir::BinOp::Add];
        let down = [ir::BinOp::SubChecked, ir::BinOp::Sub];
        let one = |v: ir::ValueId| self.constant(v) == Some(1);
        // The start of `lo`, the tests on starts, the range a counted index
        // keeps past the guard, and for each index the end it stays below
        // (`true`) or at most reaches.
        let mut below = Vec::new();
        let (lo0, counted, ends): (_, _, EndOf<'_>) = match shape {
            Shape::Pair(lo, hi) => {
                let lo0 = self.start(h, &into.args, lo, up, |v| self.non_negative(v))?;
                let hi0 = self.start(h, &into.args, hi, down, |v| self.non_negative(v))?;
                (
                    lo0,
                    None,
                    Box::new(move |index| {
                        (index == hi)
                            .then_some((Ends::Value(hi0), true))
                            .or((index == lo).then_some((Ends::Value(hi0), false)))
                    }),
                )
            }
            // A countdown's `lo` is `i - 1`, so `i0 <= len` keeps it in
            // bounds.
            Shape::Down(i) => {
                let i0 = self.start(h, &into.args, i, down, one)?;
                below.push((i0, i128::from(COUNT_LIMIT)));
                (
                    i0,
                    Some((i, (1, i128::from(COUNT_LIMIT - 1)), past)),
                    Box::new(move |index| {
                        (index == i).then_some((Ends::Value(i0), true)).or(self
                            .stepped(index, i, down, one)
                            .then_some((Ends::Value(i0), false)))
                    }),
                )
            }
            // Counting up by one from `i0` to `k`, with `0 <= i0 <= k`,
            // `0 <= i < k` past the guard: each index's range, read from
            // `i`'s, bounds it.
            Shape::Up(i, k) => {
                let i0 = self.start(h, &into.args, i, up, one)?;
                below.push((i0, k.saturating_add(1)));
                let range = (0, k.saturating_sub(1));
                let ranges = self.counted(i, range, past).ranges;
                (
                    i0,
                    Some((i, range, past)),
                    Box::new(move |index| match ranges.get(&index) {
                        Some((lo, hi)) if *lo >= 0 => Some((Ends::Const(*hi), true)),
                        _ => None,
                    }),
                )
            }
        };
        let mut checks = Vec::new();
        let mut lens: Vec<(Entry, Ends, bool)> = Vec::new();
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
            let Some((end, strict)) = ends(*index) else {
                continue;
            };
            if !self.dom.dominates(past, id.index()) {
                continue;
            }
            let Some(entry) = self.entry_list(h, &into.args, *array) else {
                continue;
            };
            checks.push(id.index());
            let known = lens.iter_mut().find(|(e, at, _)| {
                e.key() == entry.key()
                    && match (at, end) {
                        (Ends::Value(a), Ends::Value(b)) => *a == b,
                        (Ends::Const(_), Ends::Const(_)) => true,
                        _ => false,
                    }
            });
            match known {
                Some((_, at, s)) => {
                    // The highest constant end, and a strict test where any
                    // index needs one.
                    if let (Ends::Const(a), Ends::Const(b)) = (*at, end) {
                        *at = Ends::Const(a.max(b));
                    }
                    *s |= strict;
                }
                None => lens.push((entry, end, strict)),
            }
        }
        (!checks.is_empty()).then_some(Plan {
            header: h,
            entry: entry.index(),
            args: into.args.clone(),
            checks,
            lo0,
            lens,
            below,
            counted,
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
        while let Some(inst @ ir::Inst::GetField { agg, .. }) = self.inst(at) {
            fields.push(inst.clone());
            at = *agg;
        }
        fields.reverse();
        let k = self.param(h, at).filter(|_| !fields.is_empty())?;
        let kept = self.latches(h).all(|args| args.get(k) == Some(&at));
        kept.then(|| entry.get(k).copied())
            .flatten()
            .map(|arg| Entry { arg, fields })
    }

    /// What holds for an index `i` inside `ends` in every block past its
    /// guard.
    fn counted(&self, i: ir::ValueId, ends: (i128, i128), past: usize) -> Counts {
        let mut range: Map<ir::ValueId, (i128, i128)> = Map::default();
        range.insert(i, ends);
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
                if let (ir::BinOp::Div | ir::BinOp::Rem, Some((c, d))) = (op, of(rhs)) {
                    if c >= 1 {
                        divisors.insert(*dest);
                        // A value that isn't negative, divided by one at
                        // least `1`, stays between `0` and itself.
                        if let Some((a, b)) = of(lhs).filter(|(a, _)| *a >= 0) {
                            let ends = match op {
                                ir::BinOp::Div => {
                                    (a.checked_div(d).unwrap_or(0), b.checked_div(c).unwrap_or(b))
                                }
                                _ => (0, b.min(d.saturating_sub(1))),
                            };
                            range.insert(*dest, ends);
                        }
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
        Counts {
            plain,
            divisors,
            ranges: range,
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
        // Every constant the test reads is at least `0`.
        let constant = |code: &mut ir::Code, test: &mut Vec<ir::Inst>, c: i128| {
            emit(code, test, ir::Type::I64, &|dest| ir::Inst::Const {
                dest,
                value: ir::Const::Int {
                    bits: Magnitude::new(u128::try_from(c).unwrap_or(0)),
                    negative: false,
                },
            })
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
        let zero = constant(&mut code, &mut test, 0);
        let mut tests = vec![(ir::BinOp::Ge, plan.lo0, zero)];
        for (entry, end, strict) in &plan.lens {
            let mut xs = entry.arg;
            for field in &entry.fields {
                let ty = (field.results().first()).map(|r| self.code.ty_of(*r));
                xs = emit(
                    &mut code,
                    &mut test,
                    ty.or_ice("a field read has a result"),
                    &|dest| {
                        let mut read = field.clone();
                        if let ir::Inst::GetField { dest: d, agg, .. } = &mut read {
                            (*d, *agg) = (dest, xs);
                        }
                        read
                    },
                );
            }
            let len = emit(&mut code, &mut test, ir::Type::I64, &|dest| {
                ir::Inst::ArrayLen { dest, array: xs }
            });
            let end = match end {
                Ends::Value(v) => *v,
                Ends::Const(c) => constant(&mut code, &mut test, *c),
            };
            let op = if *strict {
                ir::BinOp::Lt
            } else {
                ir::BinOp::Le
            };
            tests.push((op, end, len));
        }
        for (start, c) in &plan.below {
            let c = constant(&mut code, &mut test, *c);
            tests.push((ir::BinOp::Lt, *start, c));
        }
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
        let (plain, divisors) = match plan.counted {
            Some((i, ends, past)) => {
                let counts = self.counted(i, ends, past);
                (counts.plain, counts.divisors)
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
