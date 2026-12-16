//! Lists a body holds once, so that an open-coded splice on them can skip
//! its count test.
//!
//! In a program that never runs Buri code on a second thread, a replace
//! answers a block held once. It writes in place, or the runtime copies the
//! list (`buri_rt_map_replace_at_owned`). The answer stays held once while
//! nothing but reads, splices, jumps, returns and constructions name it:
//! anything that could take a second count is an `incref`, or a use that hands
//! the value somewhere else. A struct or variant built from the list takes
//! over its count (`rc`'s consuming uses), so nothing names the list after it
//! without an `incref` first.
//!
//! A loop carries such a list in a block parameter. Where some edges into it
//! pass a list held once and others may not, as a loop's back edge and its
//! entry do, the others take their list over: they test its count, and copy
//! it where it is shared (`buri_rt_list_owned`). The parameter is then held
//! once too, and a swap loop tests its list's count once before the loop, not
//! on every step. A copy on the way in costs what the loop's first splice
//! would have paid for it. Only a jump takes a list over; a parameter that a
//! branch or a switch reaches is left out.

use crate::compiler::middle::ir;
use crate::hash::{Map, Set};

/// What an instruction does with a list, as [`find`] needs to know.
pub enum ListUse {
    /// A splice open-coded on LLVM, which takes `list` and answers `dest`.
    /// `fresh` says the answer is held once.
    Splice {
        list: ir::ValueId,
        dest: ir::ValueId,
        fresh: bool,
    },
    /// An operation that only reads `list`, such as `list.length`.
    Reads(ir::ValueId),
    Other,
}

/// The lists in a body that are held once wherever they are named.
#[derive(Default)]
pub struct Owned {
    /// Every such list: fresh splice answers, and the parameters of
    /// [`Owned::entered`].
    pub safe: Set<ir::ValueId>,
    /// The block parameters whose edges take their list over, where it may
    /// not be held once.
    pub entered: Set<ir::ValueId>,
}

/// The lists in `code` that are held once, given what each intrinsic call
/// does with a list. `is_list` says which values are lists.
pub fn find(
    code: &ir::Code,
    mut classify: impl FnMut(&ir::Inst) -> ListUse,
    is_list: impl Fn(ir::ValueId) -> bool,
) -> Owned {
    let mut fresh: Vec<ir::ValueId> = Vec::new();
    let mut spliced: Set<ir::ValueId> = Set::default();
    // Values named anywhere that could take a second count on them.
    let mut shared: Set<ir::ValueId> = Set::default();
    let mut operands = Vec::new();
    for block in code.blocks() {
        for inst in &block.insts {
            match inst {
                ir::Inst::ArrayLen { .. }
                | ir::Inst::DecRef { .. }
                | ir::Inst::MakeStruct { .. }
                | ir::Inst::MakeEnum { .. } => continue,
                ir::Inst::ArrayGet { index, .. } => {
                    shared.insert(*index);
                    continue;
                }
                _ => {}
            }
            operands.clear();
            inst.operands(&mut operands);
            let kept = match classify(inst) {
                ListUse::Splice {
                    list,
                    dest,
                    fresh: f,
                } => {
                    spliced.insert(list);
                    if f {
                        fresh.push(dest);
                    }
                    Some(list)
                }
                ListUse::Reads(list) => Some(list),
                ListUse::Other => None,
            };
            // The list once, and nothing else.
            if let Some(at) = kept.and_then(|k| operands.iter().position(|a| *a == k)) {
                operands.swap_remove(at);
            }
            shared.extend(operands.iter().copied());
        }
        // A jump hands its arguments on, and a return hands its value back:
        // neither keeps a count here. An argument passed twice on one edge is
        // two names for one block. Only a jump takes a list over, so a
        // parameter a branch or a switch reaches is left out.
        let jumps = matches!(block.term, ir::Term::Jump(_));
        for target in block.term.targets() {
            for (i, a) in target.args.iter().enumerate() {
                if target
                    .args
                    .get(..i)
                    .is_some_and(|before| before.contains(a))
                {
                    shared.insert(*a);
                }
            }
            if !jumps {
                shared.extend(code.get(target.block).params.iter().copied());
            }
        }
    }
    if fresh.is_empty() {
        return Owned::default();
    }
    // Each parameter's incoming arguments.
    let mut incoming: Map<ir::ValueId, Vec<ir::ValueId>> = Map::default();
    // Each argument's parameters.
    let mut passed: Map<ir::ValueId, Vec<ir::ValueId>> = Map::default();
    for block in code.blocks() {
        for target in block.term.targets() {
            let params = &code.get(target.block).params;
            for (p, a) in params.iter().zip(&target.args) {
                if is_list(*p) && !shared.contains(p) {
                    incoming.entry(*p).or_default().push(*a);
                    passed.entry(*a).or_default().push(*p);
                }
            }
        }
    }
    let known: Set<ir::ValueId> = fresh.into_iter().filter(|v| !shared.contains(v)).collect();
    // A parameter some edge passes a list held once.
    let mut flagged: Set<ir::ValueId> = Set::default();
    let mut work: Vec<ir::ValueId> = known.iter().copied().collect();
    while let Some(a) = work.pop() {
        for p in passed.get(&a).into_iter().flatten() {
            if flagged.insert(*p) {
                work.push(*p);
            }
        }
    }
    // Only where it reaches a splice: elsewhere the test on the other edges
    // is spent for nothing.
    let mut useful: Set<ir::ValueId> = flagged
        .iter()
        .copied()
        .filter(|p| spliced.contains(p))
        .collect();
    let mut work: Vec<ir::ValueId> = useful.iter().copied().collect();
    while let Some(p) = work.pop() {
        for a in incoming.get(&p).into_iter().flatten() {
            if flagged.contains(a) && useful.insert(*a) {
                work.push(*a);
            }
        }
    }
    let safe = known.union(&useful).copied().collect();
    Owned {
        safe,
        entered: useful,
    }
}
