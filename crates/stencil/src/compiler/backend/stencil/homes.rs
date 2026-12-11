//! Where in the dominator tree each frame slot has to be kept.
//!
//! A value is read only where its definition dominates the read, so its slot
//! has to hold it only in the dominator subtree of the block that defines it.
//! [`super::jit::Jit::slots`] lays the slots out down that tree: a block's
//! slots start where its immediate dominator's end. Two blocks neither of which
//! dominates the other, such as two arms of a `match` or the two sides of an
//! `if`, then lay theirs out over the same bytes, and a frame is as deep as the
//! deepest chain of blocks in the tree rather than the sum of every block.
//!
//! Control that leaves a block's subtree comes back into it only through the
//! block itself, which defines its values again. So nothing a block in another
//! subtree writes over a shared slot is read afterwards.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "counts and offsets over one function's blocks and edges, each \
              bounded by the code in hand"
)]

use crate::compiler::middle::ir;

/// The dominator tree of one function, kept from one function to the next so
/// its storage is allocated once.
///
/// Cooper, Harvey and Kennedy's iteration over reverse postorder, pushed
/// along each block's edges rather than pulled from predecessor lists: a
/// block's candidate is the nearest common dominator of the blocks met so far
/// that jump to it.
#[derive(Default)]
pub(crate) struct Dom {
    /// Each block's place in reverse postorder.
    rank: ir::PerBlock<u32>,
    /// Each block's immediate dominator, the entry's being itself. A block
    /// other than the entry that names itself has none yet.
    idom: ir::PerBlock<ir::BlockId>,
}

impl Dom {
    /// The tree of `code`, whose blocks `order` lists in reverse postorder,
    /// the entry first.
    pub(crate) fn compute(&mut self, code: &ir::Code, order: &[ir::BlockId]) {
        let Dom { rank, idom } = self;
        *rank = code.per_block_in(rank, 0);
        for (i, b) in order.iter().enumerate() {
            *rank.get_mut(*b) = i as u32;
        }
        *idom = code.per_block_in(idom, ir::BlockId::ENTRY);
        for (b, d) in idom.iter_mut() {
            *d = b;
        }
        // Every edge into a block from one before it in `order` is met before
        // the block's own edges are, so one pass settles a function whose
        // every other edge goes back to a block that dominates its source:
        // the meet leaves such a block's dominator where it was. Only an
        // edge into a loop that is not entered through its header moves one,
        // and then the pass runs again.
        let mut changed = true;
        while changed {
            changed = false;
            for b in order.iter().copied() {
                for t in code.get(b).term.targets() {
                    let t = t.block;
                    let was = *idom.get(t);
                    let now = if was == t {
                        b
                    } else {
                        meet(rank, idom, was, b)
                    };
                    changed |= (now != was) & (rank.get(t) <= rank.get(b));
                    *idom.get_mut(t) = now;
                }
            }
        }
    }

    /// The immediate dominator of `b`; the entry's is the entry.
    pub(crate) fn idom(&self, b: ir::BlockId) -> ir::BlockId {
        *self.idom.get(b)
    }

    /// The nearest block that dominates both `a` and `b`.
    pub(crate) fn meet(&self, a: ir::BlockId, b: ir::BlockId) -> ir::BlockId {
        meet(&self.rank, &self.idom, a, b)
    }
}

/// [`Dom::meet`], over the tables [`Dom::compute`] is filling.
fn meet(
    rank: &ir::PerBlock<u32>,
    idom: &ir::PerBlock<ir::BlockId>,
    mut a: ir::BlockId,
    mut b: ir::BlockId,
) -> ir::BlockId {
    while a != b {
        while rank.get(a) > rank.get(b) {
            a = *idom.get(a);
        }
        while rank.get(b) > rank.get(a) {
            b = *idom.get(b);
        }
    }
    a
}
