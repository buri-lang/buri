//! Steps past a checked index: a checked `i + 1` where a test that dominates
//! it found `i` below a list's length.
//!
//! `list.get(xs, i)` finds its element only where `i < xs.length()` unsigned,
//! and a length is below `2^63`. So past that test `0 <= i < 2^63 - 1`, and
//! `i + 1` can't leave `Int`: it is an `add nuw` with no check.
//!
//! LLVM finds this itself only while the test still dominates the add. A loop
//! whose index starts at a constant, such as brainfuck's `run` once IPSCCP
//! folds its start, rotates so that the test follows the add, and the three
//! `pc + 1`s kept their overflow checks.

use crate::compiler::middle::ir;
use crate::compiler::semantics::types::Prim;
use crate::hash::{Map, Set};

/// The checked `+ 1`s in `code` that can't overflow, by their result.
pub(super) fn find(code: &ir::Code) -> Set<ir::ValueId> {
    let mut lengths: Set<ir::ValueId> = Set::default();
    let mut ones: Set<ir::ValueId> = Set::default();
    let mut compares: Vec<(ir::ValueId, ir::ValueId, ir::ValueId, bool)> = Vec::new();
    let mut adds: Vec<(usize, ir::ValueId, ir::ValueId, ir::ValueId)> = Vec::new();
    for (id, block) in code.iter() {
        for inst in &block.insts {
            match inst {
                ir::Inst::ArrayLen { dest, .. } => {
                    lengths.insert(*dest);
                }
                ir::Inst::Const {
                    dest,
                    value:
                        ir::Const::Int {
                            bits,
                            negative: false,
                        },
                } if bits.get() == 1 => {
                    ones.insert(*dest);
                }
                ir::Inst::Binary {
                    dest,
                    op: op @ (ir::BinOp::Ge | ir::BinOp::Lt),
                    prim: Prim::U64,
                    lhs,
                    rhs,
                    ..
                } => compares.push((*dest, *lhs, *rhs, matches!(op, ir::BinOp::Ge))),
                ir::Inst::Binary {
                    dest,
                    op: ir::BinOp::AddChecked,
                    prim: Prim::I64,
                    lhs,
                    rhs,
                    ..
                } => adds.push((id.index(), *dest, *lhs, *rhs)),
                _ => {}
            }
        }
    }
    // A test of `i` against a length, by its result: `i` and whether the
    // test holds when `i` is outside.
    let tests: Map<ir::ValueId, (ir::ValueId, bool)> = (compares.into_iter())
        .filter(|(_, _, n, _)| lengths.contains(n))
        .map(|(dest, i, _, outside)| (dest, (i, outside)))
        .collect();
    // The blocks each index is known inside, entered only from its test.
    let preds = code.preds();
    let mut inside: Map<ir::ValueId, Vec<usize>> = Map::default();
    let entered = code.iter().filter_map(|(id, block)| {
        let ir::Term::Branch { cond, then, else_ } = &block.term else {
            return None;
        };
        let &(index, outside) = tests.get(cond)?;
        let to = if outside { else_ } else { then }.block;
        (preds.get(to).as_slice() == [id]).then_some((index, to.index()))
    });
    for (index, to) in entered {
        inside.entry(index).or_default().push(to);
    }
    let candidates: Vec<_> = adds
        .into_iter()
        .filter_map(|(at, dest, l, r)| {
            let index = if ones.contains(&r) {
                l
            } else if ones.contains(&l) {
                r
            } else {
                return None;
            };
            inside.get(&index).map(|blocks| (at, dest, blocks))
        })
        .collect();
    if candidates.is_empty() {
        return Set::default();
    }
    let dominance = ir::dominators(code);
    candidates
        .into_iter()
        .filter(|(at, _, blocks)| blocks.iter().any(|&b| dominance.dominates(b, *at)))
        .map(|(_, dest, _)| dest)
        .collect()
}
