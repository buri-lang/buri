//! A jump to a block that holds nothing goes on itself: past the block's
//! own jump, or past its branch on a constant the jump passes.
//!
//! ```text
//! b6():
//!   v22 = get v7[v18]
//!   jump b9()
//! b9():
//!   jump b8(v22)
//! ```
//!
//! An inlined `withDefault` answers its `.Some` arm's payload through a block
//! like `b9`. Here `b6` jumps to `b8(v22)` itself, so the payload is defined in
//! the block that passes it, which is where the stencil backend puts a value
//! straight into the slot of the parameter it is passed as.
//!
//! ```text
//! b3():
//!   v7 = const true
//!   jump b1(v7)
//! b1(v3):
//!   branch v3, b4(), b5()
//! ```
//!
//! An `==` of two tags is a `Bool` made on each side of the test and passed
//! to its join, which `number.min` then tests again. Here `b3` jumps to `b4`
//! itself, and a `Bool` nothing reads any more is not made.
//!
//! **When.** The block jumped to holds no instruction, and is not the block
//! that jumps. Past a jump, the jump into the block carries no arguments, so
//! the block has no parameters, and a value its jump passes is defined where
//! it dominates every block that jumps to the block. Past a branch, the
//! block's one parameter is what it tests, and no other block reads it, and
//! the jump passes a constant `Bool` for it, which also takes the parameter's
//! place in the arguments the branch passes. A parameter read further on,
//! such as a `counted` that two `&&`s after its `||` test, keeps the block.
//! Neither leads a block back to itself.

use crate::compiler::middle::ir::{BlockId, Code, Const, Inst, PerValue, Term, ValueId};

/// Points each jump to a block that holds nothing past that block ([the
/// module docs](self)), and drops the blocks nothing enters any more.
pub fn skip(code: &mut Code) {
    let mut bools: PerValue<Option<bool>> = code.per_value(None);
    // The block of each value's one read, or `None` where several blocks
    // read it.
    let mut reader: PerValue<Option<Option<BlockId>>> = code.per_value(None);
    let mut ops = Vec::new();
    for (b, block) in code.iter() {
        ops.clear();
        for inst in &block.insts {
            inst.operands(&mut ops);
            if let Inst::Const {
                dest,
                value: Const::Bool(c),
            } = inst
            {
                *bools.get_mut(*dest) = Some(*c);
            }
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
    let blocks: Vec<BlockId> = code.iter().map(|(b, _)| b).collect();
    let mut skipped = false;
    // The constants a skipped branch tested, which nothing may read now.
    let mut tested = Vec::new();
    for b in blocks {
        let Term::Jump(t) = &code.get(b).term else {
            continue;
        };
        let e = code.get(t.block);
        if !e.insts.is_empty() || t.block == b {
            continue;
        }
        let on = match &e.term {
            Term::Jump(on) if t.args.is_empty() => on.clone(),
            Term::Branch { cond, then, else_ }
                if e.params == [*cond] && *reader.get(*cond) == Some(Some(t.block)) =>
            {
                let Some(&arg) = t.args.first() else {
                    continue;
                };
                let Some(taken) = *bools.get(arg) else {
                    continue;
                };
                tested.push(arg);
                let mut on = if taken { then.clone() } else { else_.clone() };
                for a in &mut on.args {
                    if a == cond {
                        *a = arg;
                    }
                }
                on
            }
            _ => continue,
        };
        if on.block != b {
            code.get_mut(b).term = Term::Jump(on);
            skipped = true;
        }
    }
    if !tested.is_empty() {
        unmake(code, &tested);
    }
    if skipped {
        code.retain_reachable();
    }
}

/// Drops each of `consts` that nothing reads.
fn unmake(code: &mut Code, consts: &[ValueId]) {
    let mut read: PerValue<bool> = code.per_value(false);
    let mut ops = Vec::new();
    for (_, block) in code.iter() {
        ops.clear();
        for inst in &block.insts {
            inst.operands(&mut ops);
        }
        block.term.operands(&mut ops);
        for t in block.term.targets() {
            ops.extend_from_slice(&t.args);
        }
        for o in &ops {
            *read.get_mut(*o) = true;
        }
    }
    let ids: Vec<BlockId> = code.iter().map(|(b, _)| b).collect();
    for b in ids {
        code.get_mut(b).insts.retain(|i| match i {
            Inst::Const { dest, .. } => *read.get(*dest) || !consts.contains(dest),
            _ => true,
        });
    }
}
