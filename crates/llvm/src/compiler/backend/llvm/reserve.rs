//! Room for a counted push loop, set aside on the way in.
//!
//! Three shapes qualify — each pushes onto a list once a trip and runs a known
//! number of trips unless it aborts first:
//!
//! ```text
//! loop(xs, n): if n == 0 { done(xs) } else { loop(xs.push(x), n - 1) }
//! loop(xs, i): if i == lim { done(xs) } else { loop(xs.push(x), i + 1) }
//! loop(xs, j): match b.get(j - c) { .None => done(xs), .Some(_) => loop(xs.push(x), j + 1) }
//! ```
//!
//! Entered with a positive trip count, the edge into the loop hands the list to
//! the runtime (`buri_rt_list_reserve`), which answers it held once with room
//! for that many more pushes, and the pushes never grow the block. The block is
//! a size growing by doubling makes, so it isn't held any longer than one the
//! pushes would have grown. A small inline test keeps a block that already has
//! the room without calling the runtime.
//!
//! Only the LLVM backend asks, so only release builds reserve.

use crate::compiler::middle::ir;
use crate::compiler::semantics::types::Prim;
use crate::diagnostics::Invariant;
use crate::hash::{Map, Set};

/// An invariant upper bound for a count-up loop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Bound {
    /// A value already defined at the loop's entry block.
    Value(ir::ValueId),
    /// A constant 64-bit signed integer.
    Const(i64),
}

/// How to compute the loop's trip count at its entry block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Count {
    /// Count down from `start` to `0` by `1`: trip count is `start`.
    Down(ir::ValueId),
    /// Count up from `start` to `limit` by `1`: `max(0, limit - start)`.
    Up { start: ir::ValueId, limit: Bound },
    /// Count up from `start` by `1` while `(i - offset) <_u array.len`:
    /// `if start >= offset && (start - offset) < array.len { array.len - (start - offset) } else { 0 }`.
    UpArray {
        start: ir::ValueId,
        array: ir::ValueId,
        offset: u64,
    },
}

/// A list an edge into a loop's header hands the runtime, with the count of
/// pushes the loop makes onto it.
pub(super) struct Reserve {
    /// The block whose jump enters the loop.
    pub entry: usize,
    /// The list's position among the header's parameters.
    pub at: usize,
    /// The trip count the entry computes for the loop.
    pub count: Count,
    /// The pushes onto the list whose answer only goes round the loop, read
    /// or not. Where the entry set the room aside, each of these finds the
    /// block held once with room for one more ([`Loops::sole_pushes`]).
    pub pushes: Vec<ir::ValueId>,
}

/// Every reserve `code` qualifies for. `pushed` answers the list a push
/// reads, where an instruction is one, and its answer.
pub(super) fn find(
    code: &ir::Code,
    pushed: impl Fn(&ir::Inst) -> Option<(ir::ValueId, ir::ValueId)>,
) -> Vec<Reserve> {
    // Most functions push nothing, and those need no dominator tree.
    let mut pushes: Map<ir::ValueId, ir::ValueId> = Map::default();
    let mut defs: Map<ir::ValueId, &ir::Inst> = Map::default();
    let mut def_block: Map<ir::ValueId, usize> = Map::default();
    for (bid, block) in code.iter() {
        let bi = bid.index();
        for p in &block.params {
            def_block.insert(*p, bi);
        }
        for inst in &block.insts {
            if let Some((list, dest)) = pushed(inst) {
                pushes.insert(dest, list);
            }
            for r in inst.results() {
                defs.insert(*r, inst);
                def_block.insert(*r, bi);
            }
        }
    }
    if pushes.is_empty() {
        return Vec::new();
    }
    let loops = Loops {
        code,
        dom: ir::dominators(code),
        preds: code.preds(),
        defs,
        def_block,
        pushes,
    };
    (1..code.blocks().len())
        .flat_map(|h| loops.plan(h))
        .collect()
}

struct Loops<'c> {
    code: &'c ir::Code,
    dom: ir::Dominance,
    preds: ir::PerBlock<Vec<ir::BlockId>>,
    defs: Map<ir::ValueId, &'c ir::Inst>,
    def_block: Map<ir::ValueId, usize>,
    /// Each push's answer, and the list it reads.
    pushes: Map<ir::ValueId, ir::ValueId>,
}

/// Constant signed `i64` encoded by an `ir::Const::Int`.
fn const_i64(inst: &ir::Inst) -> Option<i64> {
    let ir::Inst::Const {
        value: ir::Const::Int { bits, negative },
        ..
    } = inst
    else {
        return None;
    };
    let mag = bits.get();
    if *negative {
        if mag == (1u128 << 63) {
            Some(i64::MIN)
        } else {
            i64::try_from(mag).ok().and_then(i64::checked_neg)
        }
    } else {
        i64::try_from(mag).ok()
    }
}

impl Loops<'_> {
    fn is_int(&self, v: ir::ValueId, want: u128) -> bool {
        matches!(
            self.defs.get(&v),
            Some(ir::Inst::Const {
                value: ir::Const::Int { bits, negative: false },
                ..
            }) if bits.get() == want
        )
    }

    fn const_offset(&self, v: ir::ValueId) -> Option<u64> {
        let ir::Inst::Const {
            value:
                ir::Const::Int {
                    bits,
                    negative: false,
                },
            ..
        } = self.defs.get(&v)?
        else {
            return None;
        };
        u32::try_from(bits.get()).ok().map(u64::from)
    }

    /// Resolves a loop-invariant value `v` to a value available at `entry`:
    /// either a header parameter passed unchanged on every latch, or a value
    /// defined in a block that dominates `entry`.
    fn invariant_value(
        &self,
        v: ir::ValueId,
        params: &[ir::ValueId],
        into: &ir::Target,
        latches: &[&[ir::ValueId]],
        entry: usize,
    ) -> Option<ir::ValueId> {
        if let Some(k) = params.iter().position(|p| *p == v) {
            return latches
                .iter()
                .all(|args| args.get(k) == Some(&v))
                .then(|| into.args.get(k).copied())
                .flatten();
        }
        self.def_block
            .get(&v)
            .copied()
            .filter(|b| self.dom.dominates(*b, entry))
            .map(|_| v)
    }

    /// Resolves a loop-invariant bound to either a constant `i64` (even if
    /// materialized inside the loop header) or a value dominating `entry`.
    fn invariant_bound(
        &self,
        v: ir::ValueId,
        params: &[ir::ValueId],
        into: &ir::Target,
        latches: &[&[ir::ValueId]],
        entry: usize,
    ) -> Option<Bound> {
        if let Some(c) = self.defs.get(&v).and_then(|inst| const_i64(inst)) {
            return Some(Bound::Const(c));
        }
        self.invariant_value(v, params, into, latches, entry)
            .map(Bound::Value)
    }

    /// Whether every latch steps header parameter `k` (`var`) by `+1` (`up`)
    /// or `-1` (`!up`).
    fn steps_by_one(
        &self,
        latches: &[&[ir::ValueId]],
        k: usize,
        var: ir::ValueId,
        up: bool,
    ) -> bool {
        latches.iter().all(|args| {
            args.get(k).is_some_and(|a| match self.defs.get(a) {
                Some(ir::Inst::Binary { op, lhs, rhs, .. }) if up => {
                    matches!(op, ir::BinOp::AddChecked | ir::BinOp::Add)
                        && ((*lhs == var && self.is_int(*rhs, 1))
                            || (*rhs == var && self.is_int(*lhs, 1)))
                }
                Some(ir::Inst::Binary { op, lhs, rhs, .. }) => {
                    matches!(op, ir::BinOp::SubChecked | ir::BinOp::Sub)
                        && *lhs == var
                        && self.is_int(*rhs, 1)
                }
                _ => false,
            })
        })
    }

    /// Recognizes `i` or `i - c` (with `0 <= c <= u32::MAX`) where `i` is a
    /// header parameter.
    fn header_index(
        &self,
        v: ir::ValueId,
        params: &[ir::ValueId],
    ) -> Option<(usize, ir::ValueId, u64)> {
        if let Some(k) = params.iter().position(|p| *p == v) {
            return Some((k, v, 0));
        }
        let ir::Inst::Binary {
            op: ir::BinOp::SubChecked | ir::BinOp::Sub,
            prim: Prim::I64,
            lhs,
            rhs,
            ..
        } = self.defs.get(&v)?
        else {
            return None;
        };
        let k = params.iter().position(|p| p == lhs)?;
        let offset = self.const_offset(*rhs)?;
        Some((k, *lhs, offset))
    }

    /// Matches the loop's guard branch and returns `(exit_block, body_block, count)`.
    #[allow(clippy::too_many_arguments)]
    fn match_guard(
        &self,
        cond: ir::ValueId,
        then: usize,
        else_: usize,
        params: &[ir::ValueId],
        into: &ir::Target,
        latches: &[&[ir::ValueId]],
        entry: usize,
    ) -> Option<(usize, usize, Count)> {
        let &ir::Inst::Binary {
            op, prim, lhs, rhs, ..
        } = *self.defs.get(&cond)?
        else {
            return None;
        };
        match prim {
            Prim::I64 => {
                // Count-down to 0: `n == 0` / `n <= 0` exits via `then`,
                // `n != 0` / `n > 0` exits via `else_`.
                if let Some(kn) = params.iter().position(|p| *p == lhs) {
                    if self.is_int(rhs, 0) && self.steps_by_one(latches, kn, lhs, false) {
                        let (exit, body) = match op {
                            ir::BinOp::Eq | ir::BinOp::Le => (then, else_),
                            ir::BinOp::Ne | ir::BinOp::Gt => (else_, then),
                            _ => return None,
                        };
                        let start = *into.args.get(kn)?;
                        return Some((exit, body, Count::Down(start)));
                    }
                }
                // Count-up to an invariant limit: `i == lim` / `i >= lim`
                // (or `lim <= i`) exits via `then`; `i != lim` / `i < lim`
                // (or `lim > i`) exits via `else_`.
                let (ki, iv, lim_v, exit, body) =
                    if let Some(ki) = params.iter().position(|p| *p == lhs) {
                        let (exit, body) = match op {
                            ir::BinOp::Eq | ir::BinOp::Ge => (then, else_),
                            ir::BinOp::Ne | ir::BinOp::Lt => (else_, then),
                            _ => return None,
                        };
                        (ki, lhs, rhs, exit, body)
                    } else {
                        let ki = params.iter().position(|p| *p == rhs)?;
                        let (exit, body) = match op {
                            ir::BinOp::Eq | ir::BinOp::Le => (then, else_),
                            ir::BinOp::Ne | ir::BinOp::Gt => (else_, then),
                            _ => return None,
                        };
                        (ki, rhs, lhs, exit, body)
                    };
                if !self.steps_by_one(latches, ki, iv, true) {
                    return None;
                }
                let start = *into.args.get(ki)?;
                let limit = self.invariant_bound(lim_v, params, into, latches, entry)?;
                Some((exit, body, Count::Up { start, limit }))
            }
            Prim::U64 => {
                // Bounds-guarded count-up: `(i - c) >=_u array.len` exits via
                // `then`, `(i - c) <_u array.len` exits via `else_`.
                let (idx_v, len_v, exit, body) = match op {
                    ir::BinOp::Ge => (lhs, rhs, then, else_),
                    ir::BinOp::Lt => (lhs, rhs, else_, then),
                    _ => return None,
                };
                let Some(ir::Inst::ArrayLen { array, .. }) = self.defs.get(&len_v) else {
                    return None;
                };
                let (ki, iv, offset) = self.header_index(idx_v, params)?;
                if !self.steps_by_one(latches, ki, iv, true) {
                    return None;
                }
                let start = *into.args.get(ki)?;
                let array = self.invariant_value(*array, params, into, latches, entry)?;
                Some((
                    exit,
                    body,
                    Count::UpArray {
                        start,
                        array,
                        offset,
                    },
                ))
            }
            _ => None,
        }
    }

    /// The reserves on the way into the loop `h` heads.
    fn plan(&self, h: usize) -> Vec<Reserve> {
        let header = ir::BlockId::at(h);
        let params = &self.code.get(header).params;
        let inside = |b: usize| self.dom.dominates(h, b);
        let preds = self.preds.get(header);
        let mut outside = preds.iter().filter(|p| !inside(p.index()));
        let (Some(entry), None) = (outside.next(), outside.next()) else {
            return Vec::new();
        };
        // Only a jump's reserve is made ([`super::emit`]), but the others
        // are found as well: a loop entered by a branch has none.
        let into = self
            .code
            .get(*entry)
            .term
            .targets()
            .find(|t| t.block == header)
            .or_ice("an edge into a header is one of its entry's targets");
        let latch_blocks: Vec<usize> = preds
            .iter()
            .map(|p| p.index())
            .filter(|p| inside(*p))
            .collect();
        let latches: Vec<&[ir::ValueId]> = latch_blocks
            .iter()
            .flat_map(|p| self.code.get(ir::BlockId::at(*p)).term.targets())
            .filter(|t| t.block == header)
            .map(|t| &t.args[..])
            .collect();
        // The lists every trip pushes onto once, and passes on.
        let lists: Vec<(usize, ir::ValueId)> = params
            .iter()
            .copied()
            .enumerate()
            .filter(|(k, xs)| {
                !latches.is_empty()
                    && latches
                        .iter()
                        .all(|args| args.get(*k).is_some_and(|a| self.pushes.get(a) == Some(xs)))
            })
            .collect();
        if lists.is_empty() {
            return Vec::new();
        }
        // The guard: the first branch past the header's jumps. Jumps that only
        // go round end the walk at a jump, which is no guard.
        let at = std::iter::successors(Some(header), |b| match &self.code.get(*b).term {
            ir::Term::Jump(t) => Some(t.block),
            _ => None,
        })
        .take(self.code.blocks().len())
        .last()
        .unwrap_or(header);
        let ir::Term::Branch { cond, then, else_ } = &self.code.get(at).term else {
            return Vec::new();
        };
        let Some((exit, body, count)) = self.match_guard(
            *cond,
            then.block.index(),
            else_.block.index(),
            params,
            into,
            &latches,
            entry.index(),
        ) else {
            return Vec::new();
        };
        // The trips: every block of the loop that the exit doesn't lead to.
        // Every latch must lie in `trips` (ruling out a reversed guard where
        // the `exit` edge is actually the loop body), and none of `trips` may
        // leave any other way than by aborting or through `exit`.
        let trips: Set<usize> = (0..self.code.blocks().len())
            .filter(|b| inside(*b) && !self.dom.dominates(exit, *b))
            .collect();
        let leaves = !latch_blocks.iter().all(|b| trips.contains(b))
            || trips.iter().any(|b| {
                let term = &self.code.get(ir::BlockId::at(*b)).term;
                matches!(term, ir::Term::Return(_))
                    || term.targets().any(|t| {
                        let to = t.block.index();
                        !trips.contains(&to) && to != exit
                    })
            });
        if leaves {
            return Vec::new();
        }
        let body_exclusive = self.preds.get(ir::BlockId::at(body)).as_slice() == [at];
        lists
            .into_iter()
            .filter(|(k, xs)| {
                self.only_pushed(&trips, *xs)
                    && into
                        .args
                        .get(*k)
                        .is_some_and(|given| into.args.iter().filter(|a| *a == given).count() == 1)
            })
            .map(|(at, xs)| Reserve {
                entry: entry.index(),
                at,
                count,
                pushes: if body_exclusive {
                    self.sole_pushes(&trips, header, at, xs, body)
                } else {
                    Vec::new()
                },
            })
            .collect()
    }

    /// The pushes onto `xs`, the header's parameter `at`, where every one's
    /// answer is only read or passed back as that parameter, and every push is
    /// dominated by `body` (so the exit iteration never pushes). A trip then
    /// pushes once, onto the block the last trip's push answered, and the
    /// list it pushed onto is dropped before the next ([`Self::only_pushed`]):
    /// held once, entered with room for every trip, the block is held once
    /// with room at each push. Empty where any answer goes anywhere else.
    fn sole_pushes(
        &self,
        trips: &Set<usize>,
        header: ir::BlockId,
        at: usize,
        xs: ir::ValueId,
        body: usize,
    ) -> Vec<ir::ValueId> {
        // Only the trips' own: a push past the loop finds the room used up.
        let mut pushes = Vec::new();
        for &b in trips {
            for inst in &self.code.get(ir::BlockId::at(b)).insts {
                for r in inst.results() {
                    if self.pushes.get(r) == Some(&xs) {
                        if !self.dom.dominates(body, b) {
                            return Vec::new();
                        }
                        pushes.push(*r);
                    }
                }
            }
        }
        let mut operands = Vec::new();
        let kept = trips.iter().all(|b| {
            let block = self.code.get(ir::BlockId::at(*b));
            let insts = block.insts.iter().all(|inst| {
                operands.clear();
                inst.operands(&mut operands);
                matches!(inst, ir::Inst::ArrayLen { .. } | ir::Inst::ArrayGet { .. })
                    || !operands.iter().any(|v| pushes.contains(v))
            });
            // A trip's terminator names no list: it doesn't return, and it
            // branches on a flag or switches on a tag.
            let targets = block.term.targets().all(|t| {
                t.args
                    .iter()
                    .enumerate()
                    .all(|(k, a)| !pushes.contains(a) || (t.block == header && k == at))
            });
            insts && targets
        });
        if kept {
            pushes
        } else {
            Vec::new()
        }
    }

    /// Whether the loop names `xs` only to push onto it, read it or drop it:
    /// nothing else may hold the block the loop grows.
    fn only_pushed(&self, trips: &Set<usize>, xs: ir::ValueId) -> bool {
        let mut operands = Vec::new();
        trips.iter().all(|b| {
            let block = self.code.get(ir::BlockId::at(*b));
            let insts = block.insts.iter().all(|inst| {
                let pushes = inst
                    .results()
                    .iter()
                    .any(|r| self.pushes.get(r) == Some(&xs));
                operands.clear();
                inst.operands(&mut operands);
                pushes
                    || !operands.contains(&xs)
                    || matches!(
                        inst,
                        ir::Inst::ArrayLen { .. }
                            | ir::Inst::ArrayGet { .. }
                            | ir::Inst::DecRef { .. }
                    )
            });
            insts && !block.term.targets().any(|t| t.args.contains(&xs))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::semantics::typed::Magnitude;
    use crate::compiler::semantics::types::Ty;

    fn int_c(n: u128, negative: bool) -> ir::Const {
        ir::Const::Int {
            bits: Magnitude::new(n),
            negative,
        }
    }

    fn list_ir_type() -> ir::Type {
        let mut types = ir::TypeList::default();
        let i64_ty = Ty::con(Prim::I64.con(), []);
        ir::Type::Agg(ir::Agg::List(types.push_list(
            "[Int]".into(),
            Ty::array(i64_ty),
            i64_ty,
        )))
    }

    fn push_inst(dest: ir::ValueId, list: ir::ValueId, item: ir::ValueId) -> ir::Inst {
        ir::Inst::CallIntrinsic {
            dest,
            key: ir::IntrinsicId::at(0),
            answer: ir::Answer::Out,
            args: Box::new([list, item]),
        }
    }

    fn extract_push(inst: &ir::Inst) -> Option<(ir::ValueId, ir::ValueId)> {
        match inst {
            ir::Inst::CallIntrinsic { dest, args, .. } => Some((args[0], *dest)),
            _ => None,
        }
    }

    #[test]
    fn plans_count_up_eq_and_lt_and_const_limit() {
        let list_ty = list_ir_type();
        for (op, swap, use_const) in [
            (ir::BinOp::Eq, false, true),
            (ir::BinOp::Ge, false, false),
            (ir::BinOp::Lt, false, false),
            (ir::BinOp::Le, true, false),
            (ir::BinOp::Gt, true, false),
            (ir::BinOp::Ne, false, false),
        ] {
            let mut code = ir::Code::new(&[ir::Type::I64, ir::Type::I64, list_ty]);
            let [start, lim_arg, acc0] = [
                code.entry().params[0],
                code.entry().params[1],
                code.entry().params[2],
            ];
            let (hdr, [i, acc]) = code.block_of([ir::Type::I64, list_ty]);
            let body = code.block(&[]);
            let exit = code.block(&[]);

            code.get_mut(ir::BlockId::ENTRY).term =
                ir::Term::Jump(ir::Target::new(hdr, vec![start, acc0]));

            let lim_v = if use_const {
                let c = code.value(ir::Type::I64);
                code.get_mut(hdr).insts.push(ir::Inst::Const {
                    dest: c,
                    value: int_c(16, false),
                });
                c
            } else {
                lim_arg
            };
            let cond = code.value(ir::Type::I1);
            let (lhs, rhs) = if swap { (lim_v, i) } else { (i, lim_v) };
            code.get_mut(hdr).insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: cond,
                op,
                prim: Prim::I64,
                lhs,
                rhs,
            });
            let exits_on_then = matches!(op, ir::BinOp::Eq | ir::BinOp::Ge | ir::BinOp::Le);
            code.get_mut(hdr).term = ir::Term::Branch {
                cond,
                then: ir::Target::to(if exits_on_then { exit } else { body }),
                else_: ir::Target::to(if exits_on_then { body } else { exit }),
            };

            let one = code.value(ir::Type::I64);
            let next_i = code.value(ir::Type::I64);
            let next_acc = code.value(list_ty);
            let b = code.get_mut(body);
            b.insts.push(ir::Inst::Const {
                dest: one,
                value: int_c(1, false),
            });
            b.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: next_i,
                op: ir::BinOp::AddChecked,
                prim: Prim::I64,
                lhs: i,
                rhs: one,
            });
            b.insts.push(push_inst(next_acc, acc, i));
            b.term = ir::Term::Jump(ir::Target::new(hdr, vec![next_i, next_acc]));
            code.get_mut(exit).term = ir::Term::Return(acc);

            let res = find(&code, extract_push);
            assert_eq!(res.len(), 1, "op={op:?} swap={swap} const={use_const}");
            let want_lim = if use_const {
                Bound::Const(16)
            } else {
                Bound::Value(lim_arg)
            };
            assert_eq!(
                res[0].count,
                Count::Up {
                    start,
                    limit: want_lim
                }
            );
            assert_eq!(res[0].pushes, vec![next_acc]);
        }
    }

    #[test]
    fn plans_bounds_guarded_array_loops_with_and_without_offset() {
        let list_ty = list_ir_type();
        for (offset, op) in [
            (0u64, ir::BinOp::Ge),
            (1u64, ir::BinOp::Ge),
            (1u64, ir::BinOp::Lt),
        ] {
            let mut code = ir::Code::new(&[list_ty, ir::Type::I64, list_ty]);
            let [arr0, start, acc0] = [
                code.entry().params[0],
                code.entry().params[1],
                code.entry().params[2],
            ];
            let (hdr, [arr, j, acc]) = code.block_of([list_ty, ir::Type::I64, list_ty]);
            let body = code.block(&[]);
            let exit = code.block(&[]);

            code.get_mut(ir::BlockId::ENTRY).term =
                ir::Term::Jump(ir::Target::new(hdr, vec![arr0, start, acc0]));

            let idx = if offset == 0 {
                j
            } else {
                let c = code.value(ir::Type::I64);
                let sub = code.value(ir::Type::I64);
                let hb = code.get_mut(hdr);
                hb.insts.push(ir::Inst::Const {
                    dest: c,
                    value: int_c(u128::from(offset), false),
                });
                hb.insts.push(ir::Inst::Binary {
                    site: ir::Site::NONE,
                    dest: sub,
                    op: ir::BinOp::SubChecked,
                    prim: Prim::I64,
                    lhs: j,
                    rhs: c,
                });
                sub
            };
            let len = code.value(ir::Type::I64);
            let cond = code.value(ir::Type::I1);
            let hb = code.get_mut(hdr);
            hb.insts.push(ir::Inst::ArrayLen {
                dest: len,
                array: arr,
            });
            hb.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: cond,
                op,
                prim: Prim::U64,
                lhs: idx,
                rhs: len,
            });
            hb.term = ir::Term::Branch {
                cond,
                then: ir::Target::to(if op == ir::BinOp::Ge { exit } else { body }),
                else_: ir::Target::to(if op == ir::BinOp::Ge { body } else { exit }),
            };

            let one = code.value(ir::Type::I64);
            let next_j = code.value(ir::Type::I64);
            let next_acc = code.value(list_ty);
            let b = code.get_mut(body);
            b.insts.push(ir::Inst::Const {
                dest: one,
                value: int_c(1, false),
            });
            b.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: next_j,
                op: ir::BinOp::AddChecked,
                prim: Prim::I64,
                lhs: j,
                rhs: one,
            });
            b.insts.push(push_inst(next_acc, acc, j));
            b.term = ir::Term::Jump(ir::Target::new(hdr, vec![arr, next_j, next_acc]));
            code.get_mut(exit).term = ir::Term::Return(acc);

            let res = find(&code, extract_push);
            assert_eq!(res.len(), 1);
            assert_eq!(
                res[0].count,
                Count::UpArray {
                    start,
                    array: arr0,
                    offset
                }
            );
            assert_eq!(res[0].pushes, vec![next_acc]);
        }
    }

    #[test]
    fn plans_count_down_and_rejects_reversed_or_pre_guard_push() {
        let list_ty = list_ir_type();
        // Countdown with `n <= 0` and `n > 0`
        for op in [ir::BinOp::Eq, ir::BinOp::Le, ir::BinOp::Ne, ir::BinOp::Gt] {
            let mut code = ir::Code::new(&[ir::Type::I64, list_ty]);
            let [n0, acc0] = [code.entry().params[0], code.entry().params[1]];
            let (hdr, [n, acc]) = code.block_of([ir::Type::I64, list_ty]);
            let body = code.block(&[]);
            let exit = code.block(&[]);
            code.get_mut(ir::BlockId::ENTRY).term =
                ir::Term::Jump(ir::Target::new(hdr, vec![n0, acc0]));
            let zero = code.value(ir::Type::I64);
            let cond = code.value(ir::Type::I1);
            let hb = code.get_mut(hdr);
            hb.insts.push(ir::Inst::Const {
                dest: zero,
                value: int_c(0, false),
            });
            hb.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: cond,
                op,
                prim: Prim::I64,
                lhs: n,
                rhs: zero,
            });
            let exits_then = matches!(op, ir::BinOp::Eq | ir::BinOp::Le);
            hb.term = ir::Term::Branch {
                cond,
                then: ir::Target::to(if exits_then { exit } else { body }),
                else_: ir::Target::to(if exits_then { body } else { exit }),
            };
            let one = code.value(ir::Type::I64);
            let next_n = code.value(ir::Type::I64);
            let next_acc = code.value(list_ty);
            let b = code.get_mut(body);
            b.insts.push(ir::Inst::Const {
                dest: one,
                value: int_c(1, false),
            });
            b.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: next_n,
                op: ir::BinOp::SubChecked,
                prim: Prim::I64,
                lhs: n,
                rhs: one,
            });
            b.insts.push(push_inst(next_acc, acc, n));
            b.term = ir::Term::Jump(ir::Target::new(hdr, vec![next_n, next_acc]));
            code.get_mut(exit).term = ir::Term::Return(acc);
            let res = find(&code, extract_push);
            assert_eq!(res.len(), 1);
            assert_eq!(res[0].count, Count::Down(n0));
        }

        // Negative constant bound `i == -5` and `i == i64::MIN` decode cleanly.
        assert_eq!(
            const_i64(&ir::Inst::Const {
                dest: ir::ValueId::at(0),
                value: int_c(5, true),
            }),
            Some(-5)
        );
        assert_eq!(
            const_i64(&ir::Inst::Const {
                dest: ir::ValueId::at(0),
                value: int_c(1u128 << 63, true),
            }),
            Some(i64::MIN)
        );

        // Count-up with commutative `1 + i` and `lim == i` / `lim != i` qualifies.
        for op in [ir::BinOp::Eq, ir::BinOp::Ne] {
            let mut code = ir::Code::new(&[ir::Type::I64, ir::Type::I64, list_ty]);
            let [start, lim_arg, acc0] = [
                code.entry().params[0],
                code.entry().params[1],
                code.entry().params[2],
            ];
            let (hdr, [i, acc]) = code.block_of([ir::Type::I64, list_ty]);
            let body = code.block(&[]);
            let exit = code.block(&[]);
            code.get_mut(ir::BlockId::ENTRY).term =
                ir::Term::Jump(ir::Target::new(hdr, vec![start, acc0]));
            let cond = code.value(ir::Type::I1);
            code.get_mut(hdr).insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: cond,
                op,
                prim: Prim::I64,
                lhs: lim_arg,
                rhs: i,
            });
            let exits_then = op == ir::BinOp::Eq;
            code.get_mut(hdr).term = ir::Term::Branch {
                cond,
                then: ir::Target::to(if exits_then { exit } else { body }),
                else_: ir::Target::to(if exits_then { body } else { exit }),
            };
            let one = code.value(ir::Type::I64);
            let next_i = code.value(ir::Type::I64);
            let next_acc = code.value(list_ty);
            let b = code.get_mut(body);
            b.insts.push(ir::Inst::Const {
                dest: one,
                value: int_c(1, false),
            });
            b.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: next_i,
                op: ir::BinOp::Add,
                prim: Prim::I64,
                lhs: one,
                rhs: i,
            });
            b.insts.push(push_inst(next_acc, acc, i));
            b.term = ir::Term::Jump(ir::Target::new(hdr, vec![next_i, next_acc]));
            code.get_mut(exit).term = ir::Term::Return(acc);
            let res = find(&code, extract_push);
            assert_eq!(res.len(), 1);
            assert_eq!(
                res[0].count,
                Count::Up {
                    start,
                    limit: Bound::Value(lim_arg)
                }
            );
        }

        // Reversed guard (`then` is body, `else_` is exit on `i == lim`) is rejected.
        {
            let mut code = ir::Code::new(&[ir::Type::I64, ir::Type::I64, list_ty]);
            let [start, lim_arg, acc0] = [
                code.entry().params[0],
                code.entry().params[1],
                code.entry().params[2],
            ];
            let (hdr, [i, acc]) = code.block_of([ir::Type::I64, list_ty]);
            let body = code.block(&[]);
            let exit = code.block(&[]);
            code.get_mut(ir::BlockId::ENTRY).term =
                ir::Term::Jump(ir::Target::new(hdr, vec![start, acc0]));
            let cond = code.value(ir::Type::I1);
            code.get_mut(hdr).insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: cond,
                op: ir::BinOp::Eq,
                prim: Prim::I64,
                lhs: i,
                rhs: lim_arg,
            });
            // Swapped: `then` goes to `body`, `else_` goes to `exit`.
            code.get_mut(hdr).term = ir::Term::Branch {
                cond,
                then: ir::Target::to(body),
                else_: ir::Target::to(exit),
            };
            let one = code.value(ir::Type::I64);
            let next_i = code.value(ir::Type::I64);
            let next_acc = code.value(list_ty);
            let b = code.get_mut(body);
            b.insts.push(ir::Inst::Const {
                dest: one,
                value: int_c(1, false),
            });
            b.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: next_i,
                op: ir::BinOp::AddChecked,
                prim: Prim::I64,
                lhs: i,
                rhs: one,
            });
            b.insts.push(push_inst(next_acc, acc, i));
            b.term = ir::Term::Jump(ir::Target::new(hdr, vec![next_i, next_acc]));
            code.get_mut(exit).term = ir::Term::Return(acc);
            assert!(find(&code, extract_push).is_empty());
        }

        // A push emitted in the header BEFORE the guard branch is never marked roomy.
        {
            let mut code = ir::Code::new(&[ir::Type::I64, ir::Type::I64, list_ty]);
            let [start, lim_arg, acc0] = [
                code.entry().params[0],
                code.entry().params[1],
                code.entry().params[2],
            ];
            let (hdr, [i, acc]) = code.block_of([ir::Type::I64, list_ty]);
            let body = code.block(&[]);
            let exit = code.block(&[]);
            code.get_mut(ir::BlockId::ENTRY).term =
                ir::Term::Jump(ir::Target::new(hdr, vec![start, acc0]));
            let next_acc = code.value(list_ty);
            let cond = code.value(ir::Type::I1);
            let hb = code.get_mut(hdr);
            hb.insts.push(push_inst(next_acc, acc, i));
            hb.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: cond,
                op: ir::BinOp::Eq,
                prim: Prim::I64,
                lhs: i,
                rhs: lim_arg,
            });
            hb.term = ir::Term::Branch {
                cond,
                then: ir::Target::to(exit),
                else_: ir::Target::to(body),
            };
            let one = code.value(ir::Type::I64);
            let next_i = code.value(ir::Type::I64);
            let b = code.get_mut(body);
            b.insts.push(ir::Inst::Const {
                dest: one,
                value: int_c(1, false),
            });
            b.insts.push(ir::Inst::Binary {
                site: ir::Site::NONE,
                dest: next_i,
                op: ir::BinOp::AddChecked,
                prim: Prim::I64,
                lhs: i,
                rhs: one,
            });
            b.term = ir::Term::Jump(ir::Target::new(hdr, vec![next_i, next_acc]));
            code.get_mut(exit).term = ir::Term::Return(acc);
            let res = find(&code, extract_push);
            assert_eq!(res.len(), 1);
            assert!(res[0].pushes.is_empty());
        }
    }
}
