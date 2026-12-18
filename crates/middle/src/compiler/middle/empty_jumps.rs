//! A jump to a block that holds nothing and only jumps on goes on itself.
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
//! **When.** The jump carries no arguments, so the block it enters has no
//! parameters, and that block holds no instruction and ends in a jump. A
//! value that block passes is defined where it dominates every block that
//! jumps to it, so the jump that skips it may pass it too.

use crate::compiler::middle::ir::{BlockId, Code, Term};

/// Points each jump to an empty block that only jumps on past that block
/// ([the module docs](self)), and drops the blocks nothing enters any more.
pub fn skip(code: &mut Code) {
    let blocks: Vec<BlockId> = code.iter().map(|(b, _)| b).collect();
    let mut skipped = false;
    for b in blocks {
        let Term::Jump(t) = &code.get(b).term else {
            continue;
        };
        let e = code.get(t.block);
        let Term::Jump(on) = &e.term else {
            continue;
        };
        if t.args.is_empty() && e.insts.is_empty() && on.block != t.block {
            let on = on.clone();
            code.get_mut(b).term = Term::Jump(on);
            skipped = true;
        }
    }
    if skipped {
        code.retain_reachable();
    }
}
