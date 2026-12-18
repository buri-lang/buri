//! A constant a switch's block makes for one arm, made in that arm instead.
//!
//! ```text
//! b8(v21):
//!   v25 = const 0
//!   v27 = tag v21
//!   switch v27, [0 -> b10(), 1 -> b11()]
//! b11():
//!   jump b9(v25)
//! ```
//!
//! An inlined `withDefault(0)` makes its default before the `match` it
//! wraps, so the default lands in the switch's block. [`super::known_tags`]
//! threads only a switch whose block reads its tag and nothing else, and the
//! constant ruled the `match` on every `get(i).withDefault(0)` out. Here
//! `v25` moves to the front of `b11`, and `b8` is the shape it threads.
//!
//! **When.** The block has one parameter, constants, then the read of that
//! parameter's tag, and ends in a switch on it. A constant moves when every
//! read of it is in one arm, and the switch is that arm's only way in, so the
//! constant is made on every path that reads it.

use crate::compiler::middle::ir::{BlockId, Code, Inst, PerValue, Term};

/// Moves each constant a switch's block makes for one arm into that arm
/// ([the module docs](self)).
pub fn sink(code: &mut Code) {
    let shaped = |insts: &[Inst], term: &Term, params: usize| {
        let Some((Inst::GetTag { .. }, consts)) = insts.split_last() else {
            return false;
        };
        params == 1
            && !consts.is_empty()
            && consts.iter().all(|i| matches!(i, Inst::Const { .. }))
            && matches!(term, Term::Switch { .. })
    };
    let switches: Vec<BlockId> = code
        .iter()
        .filter(|(_, b)| shaped(&b.insts, &b.term, b.params.len()))
        .map(|(b, _)| b)
        .collect();
    if switches.is_empty() {
        return;
    }
    // The one block that reads each value, or `None` where none or several do.
    let mut reader: PerValue<Option<Option<BlockId>>> = code.per_value(None);
    let mut ops = Vec::new();
    for (b, block) in code.iter() {
        ops.clear();
        for inst in &block.insts {
            inst.operands(&mut ops);
        }
        block.term.operands(&mut ops);
        for t in block.term.targets() {
            ops.extend_from_slice(&t.args);
        }
        for o in &ops {
            let r = reader.get_mut(*o);
            *r = match *r {
                None => Some(Some(b)),
                Some(Some(x)) if x == b => Some(Some(b)),
                Some(_) => Some(None),
            };
        }
    }
    let preds = code.preds();
    for s in switches {
        let arms: Vec<BlockId> = code.get(s).term.targets().map(|t| t.block).collect();
        let mut moved: Vec<(BlockId, Inst)> = Vec::new();
        for inst in &code.get(s).insts {
            let Inst::Const { dest, .. } = inst else {
                continue;
            };
            let Some(Some(arm)) = *reader.get(*dest) else {
                continue;
            };
            if arms.contains(&arm) && preds.get(arm).iter().all(|p| *p == s) {
                moved.push((arm, inst.clone()));
            }
        }
        for (arm, inst) in moved {
            let dest = inst.results();
            code.get_mut(s).insts.retain(|i| i.results() != dest);
            code.get_mut(arm).insts.insert(0, inst);
        }
    }
}
