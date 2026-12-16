//! Room for a counted push loop, set aside on the way in.
//!
//! The shape is a loop that counts down to zero and pushes onto a list once a
//! trip, as building a word letter by letter does:
//!
//! ```text
//! loop(xs, n): if n == 0 { done(xs) } else { loop(xs.push(x), n - 1) }
//! ```
//!
//! Entered with `n0 > 0`, the loop pushes `n0` times before it leaves, unless
//! it aborts first. So the edge into it hands the list to the runtime
//! (`buri_rt_list_reserve`), which answers it held once with room for `n0`
//! more, and the pushes never grow the block. The block is a size growing by
//! doubling makes, so it isn't held any longer than one the pushes would have
//! grown. A small inline test keeps a block that already has the room without
//! calling the runtime.
//!
//! Only the LLVM backend asks, so only release builds reserve.

use crate::compiler::middle::ir;
use crate::compiler::semantics::types::Prim;
use crate::diagnostics::Invariant;
use crate::hash::{Map, Set};

/// A list an edge into a loop's header hands the runtime, with the count of
/// pushes the loop makes onto it.
pub(super) struct Reserve {
    /// The block whose jump enters the loop.
    pub entry: usize,
    /// The list's position among the header's parameters.
    pub at: usize,
    /// The count the entry passes the loop.
    pub count: ir::ValueId,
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
    for inst in code.blocks().iter().flat_map(|b| &b.insts) {
        if let Some((list, dest)) = pushed(inst) {
            pushes.insert(dest, list);
        }
        for r in inst.results() {
            defs.insert(*r, inst);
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
    /// Each push's answer, and the list it reads.
    pushes: Map<ir::ValueId, ir::ValueId>,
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
        let latches: Vec<&[ir::ValueId]> = preds
            .iter()
            .filter(|p| inside(p.index()))
            .flat_map(|p| self.code.get(*p).term.targets())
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
        // The guard: the first branch past the header's jumps, on `n == 0`
        // for a parameter `n`, whose `then` edge leaves. Jumps that only go
        // round end the walk at a jump, which is no guard.
        let at = std::iter::successors(Some(header), |b| match &self.code.get(*b).term {
            ir::Term::Jump(t) => Some(t.block),
            _ => None,
        })
        .take(self.code.blocks().len())
        .last()
        .unwrap_or(header);
        let ir::Term::Branch { cond, then, .. } = &self.code.get(at).term else {
            return Vec::new();
        };
        let Some(ir::Inst::Binary {
            op: ir::BinOp::Eq,
            prim: Prim::I64,
            lhs: n,
            rhs: zero,
            ..
        }) = self.defs.get(cond)
        else {
            return Vec::new();
        };
        let Some(kn) = params.iter().position(|p| p == n) else {
            return Vec::new();
        };
        let exit = then.block.index();
        if !self.is_int(*zero, 0) {
            return Vec::new();
        }
        // The trips: every block of the loop that the exit doesn't lead to.
        // None of them may leave it any other way than by aborting or through
        // the exit, so the loop runs until `n` is zero. Lowering gives each
        // way out its own block, so an exit reached from elsewhere in the loop
        // too would be an early stop sharing the guard's; the room it set
        // aside is only room, and capped.
        let trips: Set<usize> = (0..self.code.blocks().len())
            .filter(|b| inside(*b) && !self.dom.dominates(exit, *b))
            .collect();
        let leaves = trips.iter().any(|b| {
            let term = &self.code.get(ir::BlockId::at(*b)).term;
            matches!(term, ir::Term::Return(_))
                || term.targets().any(|t| {
                    let to = t.block.index();
                    !trips.contains(&to) && to != exit
                })
        });
        // Every trip counts down by one.
        let counted = latches.iter().all(|args| {
            args.get(kn).is_some_and(|a| {
                matches!(self.defs.get(a), Some(ir::Inst::Binary { op, lhs, rhs, .. })
                    if matches!(op, ir::BinOp::SubChecked | ir::BinOp::Sub)
                        && lhs == n
                        && self.is_int(*rhs, 1))
            })
        });
        let Some(count) = into.args.get(kn).filter(|_| !leaves && counted) else {
            return Vec::new();
        };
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
                count: *count,
                pushes: self.sole_pushes(&trips, header, at, xs),
            })
            .collect()
    }

    /// The pushes onto `xs`, the header's parameter `at`, where every one's
    /// answer is only read or passed back as that parameter. A trip then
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
    ) -> Vec<ir::ValueId> {
        // Only the trips' own: a push past the loop finds the room used up.
        let pushes: Vec<ir::ValueId> = trips
            .iter()
            .flat_map(|b| &self.code.get(ir::BlockId::at(*b)).insts)
            .flat_map(ir::Inst::results)
            .filter(|r| self.pushes.get(r) == Some(&xs))
            .copied()
            .collect();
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
