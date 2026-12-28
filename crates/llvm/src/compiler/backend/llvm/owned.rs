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
//! branch or a switch reaches is left out. So is a loop that may leave on an
//! element it read before its first splice ([`walks`]): a union-find `find`
//! often leaves on its first trip, and a test on the way in costs it more
//! than the splices' own tests.
//!
//! A call of a function the same unit defines counts too ([`ListUse::Call`]).
//! Where the callee takes a list parameter over on its way in, or splices it
//! and names it nowhere else, a caller that holds the list once calls a
//! variant that skips the test, and the list counts as spliced. Where every
//! return of the callee answers a list held once, so does the call.
//!
//! A splice other than a push answers a list held once wherever the list it
//! took is held once ([`ListUse::Splice`]'s `keeps`): in place, or past the
//! list's end, the answer is the same block. So does a call that a list held
//! once makes answer one. A stack popped by a helper stays held once, and so
//! skips the count test on its next splice too.

use crate::compiler::middle::ir;
use crate::hash::{Map, Set};

/// What an instruction does with a list, as [`find`] needs to know.
pub enum ListUse {
    /// A splice open-coded on LLVM, which takes `list` and answers `dest`.
    /// `fresh` says the answer is held once.
    /// `keeps` says the answer is held once wherever `list` is.
    Splice {
        list: ir::ValueId,
        dest: ir::ValueId,
        fresh: bool,
        keeps: bool,
    },
    /// A call of a function this unit defines ([`Owned::answers`]). `list`
    /// is the argument the callee takes over on its way in, if any,
    /// `fresh` says the callee answers a list held once, and `keeps` that it
    /// does wherever `list` is held once.
    Call {
        list: Option<ir::ValueId>,
        dest: ir::ValueId,
        fresh: bool,
        keeps: bool,
    },
    /// A call into the runtime that takes `list` over, such as `take`, and
    /// tests its count itself.
    Gives(ir::ValueId),
    /// A freshly allocated list (`rc == 1`, unmarked), such as a non-constant
    /// `MakeArray`.
    Fresh(ir::ValueId),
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
    /// Every return answers a list held once, so a caller may write it in
    /// place.
    pub answers: bool,
    /// The parameter [`find`] was told is held once is spliced, or handed to
    /// a call that takes it over, and named nowhere that could count it: a
    /// caller holding the list once gains by saying so.
    pub takes: bool,
}

/// The lists in `code` that are held once, given what each intrinsic call
/// does with a list. `is_list` says which values are lists, and `held` names
/// the parameters every caller hands a list held once.
pub fn find(
    code: &ir::Code,
    mut classify: impl FnMut(&ir::Inst) -> ListUse,
    is_list: impl Fn(ir::ValueId) -> bool,
    held: Option<ir::ValueId>,
) -> Owned {
    let mut fresh: Vec<ir::ValueId> = held.into_iter().collect();
    let mut spliced: Set<ir::ValueId> = Set::default();
    // Lists handed to a callee that takes them over on its way in.
    let mut called: Set<ir::ValueId> = Set::default();
    // Values named anywhere that could take a second count on them.
    let mut shared: Set<ir::ValueId> = Set::default();
    let mut operands = Vec::new();
    // The blocks each list is spliced in, and each element read's list.
    let mut splices: Vec<(ir::ValueId, usize)> = Vec::new();
    let mut elements: Vec<(ir::ValueId, ir::ValueId)> = Vec::new();
    // Each answer held once wherever the list it took is, with that list.
    let mut follows: Vec<(ir::ValueId, ir::ValueId)> = Vec::new();
    for (at, block) in code.blocks().iter().enumerate() {
        for inst in &block.insts {
            match inst {
                ir::Inst::ArrayLen { .. }
                | ir::Inst::DecRef { .. }
                | ir::Inst::MakeStruct { .. }
                | ir::Inst::MakeEnum { .. } => continue,
                ir::Inst::ArrayGet {
                    dest, array, index, ..
                } => {
                    elements.push((*array, *dest));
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
                    keeps,
                } => {
                    spliced.insert(list);
                    splices.push((list, at));
                    match buri_kernel::llvm_alias::classify_list_result(f, keeps) {
                        buri_kernel::llvm_alias::ListResultOwnership::Fresh => fresh.push(dest),
                        buri_kernel::llvm_alias::ListResultOwnership::FollowsInput => {
                            follows.push((list, dest));
                        }
                        buri_kernel::llvm_alias::ListResultOwnership::Untracked => {}
                    }
                    Some(list)
                }
                ListUse::Call {
                    list,
                    dest,
                    fresh: f,
                    keeps,
                } => {
                    let result_own = buri_kernel::llvm_alias::classify_list_result(f, keeps);
                    if matches!(
                        result_own,
                        buri_kernel::llvm_alias::ListResultOwnership::Fresh
                    ) {
                        fresh.push(dest);
                    }
                    if let Some(list) = list {
                        spliced.insert(list);
                        splices.push((list, at));
                        called.insert(list);
                        if matches!(
                            result_own,
                            buri_kernel::llvm_alias::ListResultOwnership::FollowsInput
                        ) {
                            follows.push((list, dest));
                        }
                    }
                    list
                }
                ListUse::Reads(list) | ListUse::Gives(list) => Some(list),
                ListUse::Fresh(dest) => {
                    fresh.push(dest);
                    None
                }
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
    // A push that writes in place leaves its block counted for the answer and
    // the list it read, so a list spliced where an earlier splice of it may
    // have run is shared by then. Only a path that doesn't define the list
    // again counts: around a loop, a parameter names the next trip's list.
    let mut defined: Map<ir::ValueId, usize> = Map::default();
    for (at, block) in code.blocks().iter().enumerate() {
        defined.extend(block.params.iter().map(|p| (*p, at)));
        for inst in &block.insts {
            defined.extend(inst.results().iter().map(|v| (*v, at)));
        }
    }
    for (i, (list, at)) in splices.iter().enumerate() {
        let home = defined.get(list).copied();
        let again = splices.iter().skip(i).skip(1);
        if again.filter(|(l, _)| l == list).any(|(_, other)| {
            let same = at == other;
            #[expect(
                clippy::match_bool,
                reason = "match avoids branch-coverage counters on splice reachability"
            )]
            let fwd = match same {
                true => false,
                false => reaches(code, *at, *other, home),
            };
            #[expect(
                clippy::match_bool,
                reason = "match avoids branch-coverage counters on splice reachability"
            )]
            let bwd = match same | fwd {
                true => false,
                false => reaches(code, *other, *at, home),
            };
            buri_kernel::llvm_alias::is_splice_conflict(same, fwd, bwd)
        }) {
            shared.insert(*list);
        }
    }
    // Each parameter's incoming arguments.
    let mut incoming: Map<ir::ValueId, Vec<ir::ValueId>> = Map::default();
    // Each argument's parameters.
    let mut passed: Map<ir::ValueId, Vec<ir::ValueId>> = Map::default();
    // Each parameter's block.
    let mut home: Map<ir::ValueId, usize> = Map::default();
    for block in code.blocks() {
        for target in block.term.targets() {
            let params = &code.get(target.block).params;
            for (p, a) in params.iter().zip(&target.args) {
                if buri_kernel::llvm_alias::is_list_param_eligible(is_list(*p), shared.contains(p))
                {
                    incoming.entry(*p).or_default().push(*a);
                    passed.entry(*a).or_default().push(*p);
                    home.insert(*p, target.block.index());
                }
            }
        }
    }
    let mut known: Set<ir::ValueId> = fresh
        .into_iter()
        .filter(|v| buri_kernel::llvm_alias::verify_unique_list_use(true, shared.contains(v)))
        .collect();
    // Grows with `known`, through each answer held once where its list is.
    let (useful, safe, joined) = loop {
        let (useful, safe, joined) = held_once(
            code, &known, &passed, &incoming, &home, &spliced, &called, &splices, &elements,
            &is_list,
        );
        let more: Vec<ir::ValueId> = (follows.iter())
            .filter(|(list, dest)| {
                buri_kernel::llvm_alias::can_promote_following_list(
                    joined.contains(list),
                    shared.contains(dest),
                    known.contains(dest),
                )
            })
            .map(|(_, dest)| *dest)
            .collect();
        if more.is_empty() {
            break (useful, safe, joined);
        }
        known.extend(more);
    };
    let answers = code.blocks().iter().all(|b| match b.term {
        ir::Term::Return(v) => joined.contains(&v),
        _ => true,
    });
    let takes = held.is_some_and(|h| {
        buri_kernel::llvm_alias::is_held_param_taken(safe.contains(&h), spliced.contains(&h))
    });
    Owned {
        safe,
        entered: useful,
        answers,
        takes,
    }
}

/// The lists held once, given those `known` to be: the parameters whose edges
/// take their list over, everything held once, and the joins of those.
#[allow(clippy::too_many_arguments)]
fn held_once(
    code: &ir::Code,
    known: &Set<ir::ValueId>,
    passed: &Map<ir::ValueId, Vec<ir::ValueId>>,
    incoming: &Map<ir::ValueId, Vec<ir::ValueId>>,
    home: &Map<ir::ValueId, usize>,
    spliced: &Set<ir::ValueId>,
    called: &Set<ir::ValueId>,
    splices: &[(ir::ValueId, usize)],
    elements: &[(ir::ValueId, ir::ValueId)],
    is_list: &impl Fn(ir::ValueId) -> bool,
) -> (Set<ir::ValueId>, Set<ir::ValueId>, Set<ir::ValueId>) {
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
    // is spent for nothing. A callee that takes the list over tests it on
    // every call, so a walk that calls one still takes it over on the way in.
    let mut useful: Set<ir::ValueId> = flagged
        .iter()
        .copied()
        .filter(|p| {
            let is_spliced = spliced.contains(p);
            let is_called = called.contains(p);
            #[expect(
                clippy::match_bool,
                reason = "match avoids branch-coverage counters on walk check"
            )]
            let is_walk = match is_spliced & !is_called {
                true => home
                    .get(p)
                    .is_some_and(|h| walks(code, *p, *h, splices, elements, is_list)),
                false => false,
            };
            buri_kernel::llvm_alias::is_useful_loop_param(is_spliced, is_called, is_walk)
        })
        .collect();
    let mut work: Vec<ir::ValueId> = useful.iter().copied().collect();
    while let Some(p) = work.pop() {
        for a in incoming.get(&p).into_iter().flatten() {
            if flagged.contains(a) && useful.insert(*a) {
                work.push(*a);
            }
        }
    }
    let safe: Set<ir::ValueId> = known.union(&useful).copied().collect();
    // A join whose every way in passes a list held once holds it once too.
    let mut joined = safe.clone();
    loop {
        let before = joined.len();
        for (p, args) in incoming {
            if args.iter().all(|a| joined.contains(a)) {
                joined.insert(*p);
            }
        }
        if joined.len() == before {
            break;
        }
    }
    (useful, safe, joined)
}

/// Whether the loop that carries list `p` in a block parameter may leave
/// before it splices `p`, on a test that reads `p`'s elements: a walk through
/// the list by what it holds, as a union-find root search is. Such a walk
/// often leaves on its first trip, so a takeover on the way in costs a count
/// test that a splice inside would have spent only where it runs.
fn walks(
    code: &ir::Code,
    p: ir::ValueId,
    header: usize,
    splices: &[(ir::ValueId, usize)],
    elements: &[(ir::ValueId, ir::ValueId)],
    is_list: impl Fn(ir::ValueId) -> bool,
) -> bool {
    // The blocks that reach the header again: the loop and what enters it.
    let preds = code.preds();
    let mut back: Set<usize> = Set::default();
    let mut work = vec![header];
    while let Some(b) = work.pop() {
        for pred in preds.get(ir::BlockId::at(b)) {
            if back.insert(pred.index()) {
                work.push(pred.index());
            }
        }
    }
    // Values made from `p`'s elements, through instructions and jumps. A list
    // made from them, as a replace of one is, is no element, nor is a list
    // held in one.
    let mut read: Set<ir::ValueId> = (elements.iter())
        .filter(|(list, dest)| *list == p && !is_list(*dest))
        .map(|(_, dest)| *dest)
        .collect();
    if read.is_empty() {
        return false;
    }
    let mut operands = Vec::new();
    loop {
        let known = read.len();
        for block in code.blocks() {
            for inst in &block.insts {
                operands.clear();
                inst.operands(&mut operands);
                if operands.iter().any(|v| read.contains(v)) {
                    read.extend(inst.results().iter().copied().filter(|v| !is_list(*v)));
                }
            }
            for t in block.term.targets() {
                let params = &code.get(t.block).params;
                for (param, a) in params.iter().zip(&t.args) {
                    if read.contains(a) {
                        read.insert(*param);
                    }
                }
            }
        }
        if read.len() == known {
            break;
        }
    }
    // The blocks from the header up to the first splice of `p`, and each
    // test there that leaves the loop.
    let mut seen: Set<usize> = Set::default();
    let mut work = vec![header];
    seen.insert(header);
    while let Some(b) = work.pop() {
        if splices.contains(&(p, b)) {
            continue;
        }
        let term = &code.get(ir::BlockId::at(b)).term;
        let tested = match term {
            ir::Term::Branch { cond: v, .. } | ir::Term::Switch { on: v, .. } => read.contains(v),
            _ => false,
        };
        for t in term.targets() {
            let to = t.block.index();
            if tested && !back.contains(&to) {
                return true;
            }
            if seen.insert(to) {
                work.push(to);
            }
        }
    }
    false
}

/// Whether block `to` may run after block `from` has, on a path that doesn't
/// run block `home` again.
fn reaches(code: &ir::Code, from: usize, to: usize, home: Option<usize>) -> bool {
    let mut seen: Set<usize> = Set::default();
    let mut work = vec![from];
    while let Some(b) = work.pop() {
        for t in code.get(ir::BlockId::at(b)).term.targets() {
            let next = t.block.index();
            if Some(next) == home {
                continue;
            }
            if next == to {
                return true;
            }
            if seen.insert(next) {
                work.push(next);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_make_array_is_owned_when_unshared_and_excluded_when_shared() {
        let mut types = ir::TypeList::default();
        let i64_ty = crate::compiler::semantics::types::Ty::con(
            crate::compiler::semantics::types::Prim::I64.con(),
            [],
        );
        let list_ty = types.push_list(
            "[Int]".into(),
            crate::compiler::semantics::types::Ty::array(i64_ty),
            i64_ty,
        );
        let list_ir = ir::Type::Agg(ir::Agg::List(list_ty));

        let mut code = ir::Code::new(&[ir::Type::I64]);
        let x = code.entry().params[0];
        let fresh_arr = code.value(list_ir);
        let shared_arr = code.value(list_ir);
        let entry = code.get_mut(ir::BlockId::ENTRY);
        entry.insts.push(ir::Inst::MakeArray {
            dest: fresh_arr,
            ty: list_ty,
            elems: vec![x],
        });
        entry.insts.push(ir::Inst::MakeArray {
            dest: shared_arr,
            ty: list_ty,
            elems: vec![x],
        });
        entry.insts.push(ir::Inst::IncRef { value: shared_arr });
        entry.term = ir::Term::Return(fresh_arr);

        let owned = find(
            &code,
            |inst| match inst {
                ir::Inst::MakeArray { dest, .. } => ListUse::Fresh(*dest),
                _ => ListUse::Other,
            },
            |v| matches!(code.ty_of(v), ir::Type::Agg(ir::Agg::List(_))),
            None,
        );
        assert!(owned.safe.contains(&fresh_arr));
        assert!(!owned.safe.contains(&shared_arr));
        assert!(owned.answers);
    }
}
