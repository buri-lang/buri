//! A step past a strict bound, which can't overflow, without its check.
//!
//! ```text
//! b0(v1, v2):
//!   v3 = ge.I64 v1, v2
//!   branch v3, b1(), b2()
//! b2():
//!   v4 = 1
//!   v5 = addv.I64 v1, v4
//! ```
//!
//! `b2` runs only when `v1 < v2`, so `v1` is below its type's maximum and
//! `v1 + 1` fits. This pass makes it a plain `add`. In the same way, `v - 1`
//! is a plain `sub` where `v` is above another value. A loop counter is the
//! common case: its step had an overflow check on every iteration.
//!
//! An index below a list's length read unsigned is below it read signed
//! too, since a length is never negative.
//!
//! A fact holds in the block the branch leads to, and in each block reached
//! only from one where it holds. Only an earlier block passes its facts on,
//! so a loop's way back never does.

use crate::compiler::middle::ir::{BinOp, Code, Const, Inst, PerBlock, Term, ValueId};
use crate::compiler::semantics::types::Prim;

/// What a value is, where it matters here.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    Other,
    /// The constant `1`.
    One,
    /// A list's length.
    Length,
}

/// Makes every checked `+ 1` and `- 1` past a strict bound plain ([the
/// module docs](self)).
pub fn run(code: &mut Code) {
    let mut is = code.per_value(Is::Other);
    let mut compare = code.per_value(None);
    let mut steps = false;
    for (_, block) in code.iter() {
        for inst in &block.insts {
            match *inst {
                Inst::Const {
                    dest,
                    value:
                        Const::Int {
                            bits,
                            negative: false,
                        },
                } if bits.get() == 1 => *is.get_mut(dest) = Is::One,
                Inst::Binary {
                    dest,
                    op: op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge),
                    prim,
                    lhs,
                    rhs,
                    ..
                } => *compare.get_mut(dest) = Some((op, prim, lhs, rhs)),
                Inst::Binary {
                    op: BinOp::AddChecked | BinOp::SubChecked,
                    ..
                } => steps = true,
                Inst::ArrayLen { dest, .. } => *is.get_mut(dest) = Is::Length,
                _ => {}
            }
        }
    }
    if !steps {
        return;
    }
    // Each block's facts: `(prim, low, high)`, where `low < high` at `prim`.
    let preds = code.preds();
    let mut facts: PerBlock<Vec<(Prim, ValueId, ValueId)>> = code.per_block(Vec::new());
    for (b, _) in code.iter() {
        let [p] = preds.get(b)[..] else {
            continue;
        };
        let mut here = if p < b {
            facts.get(p).clone()
        } else {
            Vec::new()
        };
        if let Term::Branch { cond, then, else_ } = &code.get(p).term {
            // Only an edge the other side does not share says how the compare went.
            match (*compare.get(*cond), then.block == b, else_.block == b) {
                (Some((BinOp::Lt, prim, l, r)), true, false)
                | (Some((BinOp::Ge, prim, l, r)), false, true) => {
                    here.push((prim, l, r));
                    // Below a length, which is at most `Int`'s maximum, read
                    // unsigned: so at least `0` and below it read signed too.
                    if prim == Prim::U64 && *is.get(r) == Is::Length {
                        here.push((Prim::I64, l, r));
                    }
                }
                (Some((BinOp::Gt, prim, l, r)), true, false)
                | (Some((BinOp::Le, prim, l, r)), false, true) => {
                    here.push((prim, r, l));
                }
                _ => {}
            }
        }
        *facts.get_mut(b) = here;
    }
    for (b, known) in facts.iter() {
        if known.is_empty() {
            continue;
        }
        for inst in &mut code.get_mut(b).insts {
            let Inst::Binary {
                op, prim, lhs, rhs, ..
            } = inst
            else {
                continue;
            };
            let below = |v: ValueId| known.iter().any(|f| f.0 == *prim && f.1 == v);
            let above = |v: ValueId| known.iter().any(|f| f.0 == *prim && f.2 == v);
            match *op {
                BinOp::AddChecked
                    if (*is.get(*rhs) == Is::One && below(*lhs))
                        || (*is.get(*lhs) == Is::One && below(*rhs)) =>
                {
                    *op = BinOp::Add;
                }
                BinOp::SubChecked if *is.get(*rhs) == Is::One && above(*lhs) => *op = BinOp::Sub,
                _ => {}
            }
        }
    }
}
