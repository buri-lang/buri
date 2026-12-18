//! Lent copies of functions: a callee that only reads a parameter, or
//! replaces elements of its lists, may take it without a count of its own.
//!
//! A caller that keeps a value after handing it on takes a count for the
//! call (`incref x; f(x)`), and the callee gives it back. A backtracking
//! search keeps its board for the next try while a callee answers a new
//! board from it: each list's replace then finds the list shared, copies it,
//! and gives the count back. Where every use of the parameter in the callee
//! allows it, the caller skips its `incref` and calls a private copy, `f.lent`,
//! in which the parameter is borrowed:
//!
//! - its fields, read by `GetField`, are borrowed too;
//! - a replace on a borrowed list copies at once, through the runtime's
//!   `buri_rt_map_replace_at_lent`, which takes no count of the list;
//! - a borrowed value that a jump, a return or a construction hands on takes
//!   a count of its own there ([`counted`]);
//! - a `DecRef` of one goes.
//!
//! Any other use, an `IncRef` of a borrowed value included, keeps the
//! parameter owned. Without an `IncRef`, the body gives up each borrowed value
//! at most once on any path, so a count added where it is handed on is the
//! one the caller no longer took.

use crate::compiler::middle::ir;
use crate::hash::Set;

/// The values of `code` that stand for parameter `at` when every caller lends
/// it, where the body allows that and replaces at least one of them.
/// `replaced` names the list a replace the backend can lend reads.
pub fn find(
    code: &ir::Code,
    at: usize,
    mut replaced: impl FnMut(&ir::Inst) -> Option<ir::ValueId>,
) -> Option<Set<ir::ValueId>> {
    let param = *code.entry().params.get(at)?;
    let mut borrowed: Set<ir::ValueId> = Set::default();
    borrowed.insert(param);
    // A field of a borrowed value is borrowed, unless it is a scalar, which
    // is a copy.
    loop {
        let known = borrowed.len();
        for block in code.blocks() {
            for inst in &block.insts {
                if let ir::Inst::GetField { dest, agg, .. } = inst {
                    let counted = matches!(code.ty_of(*dest), ir::Type::Agg(_) | ir::Type::Ptr);
                    if counted && borrowed.contains(agg) {
                        borrowed.insert(*dest);
                    }
                }
            }
        }
        if borrowed.len() == known {
            break;
        }
    }
    let mut replaces = 0_usize;
    let mut refused = false;
    let mut operands = Vec::new();
    for block in code.blocks() {
        for inst in &block.insts {
            operands.clear();
            inst.operands(&mut operands);
            let named = operands.iter().filter(|v| borrowed.contains(v)).count();
            if named == 0 {
                continue;
            }
            let read = matches!(
                inst,
                ir::Inst::DecRef { .. }
                    | ir::Inst::GetField { .. }
                    | ir::Inst::ArrayLen { .. }
                    | ir::Inst::ArrayGet { .. }
                    | ir::Inst::MakeStruct { .. }
                    | ir::Inst::MakeEnum { .. }
            );
            // A replace may borrow its list, but not its item.
            let replace =
                replaced(inst).is_some_and(|list| named == usize::from(borrowed.contains(&list)));
            if !(read || replace) {
                return None;
            }
            replaces = replaces.saturating_add(usize::from(replace));
        }
        // Only a jump or a return may hand a borrowed value on: a count
        // added before a branch would leak on the way that doesn't take it.
        let handed = (block.term.targets()).any(|t| t.args.iter().any(|a| borrowed.contains(a)));
        refused |= handed & !matches!(block.term, ir::Term::Jump(_) | ir::Term::Return(_));
    }
    ((replaces > 0) & !refused).then_some(borrowed)
}

/// `code` with the counts a lent copy keeps: no `DecRef` of a `borrowed`
/// value, and an `IncRef` of each one a construction, a jump or a return
/// hands on, just before it does.
pub fn counted(code: &ir::Code, borrowed: &Set<ir::ValueId>) -> ir::Code {
    let mut out = code.clone();
    let taken = |v: &ir::ValueId| {
        borrowed
            .contains(v)
            .then_some(ir::Inst::IncRef { value: *v })
    };
    for block in out.blocks_mut() {
        let mut insts = Vec::with_capacity(block.insts.len());
        for inst in block.insts.drain(..) {
            match &inst {
                ir::Inst::DecRef { value } if borrowed.contains(value) => continue,
                ir::Inst::MakeStruct { fields, .. } | ir::Inst::MakeEnum { fields, .. } => {
                    insts.extend(fields.iter().filter_map(taken));
                }
                _ => {}
            }
            insts.push(inst);
        }
        match &block.term {
            ir::Term::Jump(t) => insts.extend(t.args.iter().filter_map(taken)),
            ir::Term::Return(v) => insts.extend(taken(v)),
            _ => {}
        }
        block.insts = insts;
    }
    out
}
