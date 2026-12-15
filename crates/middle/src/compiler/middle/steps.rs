//! A list loop's small step, written out in the loop.
//!
//! `xs.map(ctx, fn(x) => x * 2 + 1)` calls the lambda once an element, and
//! `lower` makes that a direct call (`lower/lists.rs`). A call costs a frame
//! and moves each argument and the answer through the calling convention, and
//! on the copy-and-patch backend a loop that calls anything keeps its
//! variables in frame slots rather than registers. So once both functions are
//! lowered, a step of a few instructions in at most [`BLOCKS`] blocks is
//! copied into the loop in place of the call. A step of more blocks, a filter
//! or a `match`, splits the loop's block at the call.
//!
//! The copy does what the call did: the counts are instructions in the step's
//! body, so it retains and releases the same values, however each parameter
//! was passed. Only a step of the caller's own codegen unit is copied, because
//! a unit's fingerprint covers its own members' bodies and no other unit's.

use crate::compiler::middle::ir::{
    Block, BlockId, Code, Func, Inst, PerValue, Target, Term, Type, ValueId,
};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::FuncIdx;
use crate::diagnostics::Invariant as _;
use crate::hash::Map as HashMap;

/// The most instructions a step's body may have to be copied: fields,
/// arithmetic and a struct or two, where the call was most of the cost. A
/// lifted lambda is named once, where it was written, so copying its body
/// adds nothing; a function passed by name is copied into each loop.
const SMALL: usize = 16;

/// Copies each step `sites` names into its loop ([the module docs](self)).
/// `sites` holds, for each function, the answer of each direct call one of
/// its list loops makes to its step.
pub fn inline(funcs: &mut Dense<FuncIdx, Func>, sites: &Dense<FuncIdx, Vec<ValueId>>) {
    let mut found: Vec<(BlockId, usize, Body)> = Vec::new();
    for (caller, dests) in sites.entries() {
        if dests.is_empty() {
            continue;
        }
        let f = funcs.get(caller);
        let code = f.code().or_ice("a function with list loops has blocks");
        // A call lowering made may sit in a block nothing reached, which is
        // gone now, so the calls are found by walking what is left.
        for (b, block) in code.iter() {
            for (i, inst) in block.insts.iter().enumerate() {
                let Inst::Call { dest, func, args } = inst else {
                    continue;
                };
                if !dests.contains(dest) {
                    continue;
                }
                if let Some(body) = small(f, funcs.get(*func), *dest, args) {
                    found.push((b, i, body));
                }
            }
        }
        // Last first, so each splice leaves the positions before it alone.
        if found.is_empty() {
            continue;
        }
        let code = funcs.get_mut(caller).code_mut();
        let code = code.or_ice("a function with list loops has blocks");
        for (b, i, body) in found.drain(..).rev() {
            splice(code, b, i, body);
        }
        unread_envs(code);
    }
}

/// Deletes each closure nothing calls, whose record of scalars only field
/// reads read: what is left of a step's closure once its body is copied into
/// the loop. Each read becomes the value the record was built from, so the
/// record, the closure and its releases go, and the loop allocates nothing
/// for its step.
///
/// Only scalars, because a field that holds counts would have to be released
/// where the closure's release freed the record.
fn unread_envs(code: &mut Code) {
    let closes = |i: &Inst| matches!(i, Inst::MakeClosure { env: Some(_), .. });
    if !code.iter().any(|(_, b)| b.insts.iter().any(closes)) {
        return;
    }
    let mut uses: HashMap<ValueId, usize> = HashMap::default();
    let mut records: HashMap<ValueId, Vec<ValueId>> = HashMap::default();
    let mut closures: Vec<(ValueId, ValueId)> = Vec::new();
    let mut reads: HashMap<ValueId, usize> = HashMap::default();
    let mut releases: HashMap<ValueId, usize> = HashMap::default();
    let mut operands = Vec::new();
    for (_, block) in code.iter() {
        for inst in &block.insts {
            match inst {
                Inst::MakeStruct { dest, fields, .. }
                    if fields.iter().all(|f| scalar(code.ty_of(*f))) =>
                {
                    records.insert(*dest, fields.clone());
                }
                Inst::MakeClosure {
                    dest,
                    env: Some(env),
                    ..
                } => closures.push((*dest, env.value)),
                Inst::GetField { agg, .. } => bump(reads.entry(*agg).or_default()),
                Inst::DecRef { value } => bump(releases.entry(*value).or_default()),
                _ => {}
            }
            operands.clear();
            inst.operands(&mut operands);
            for v in &operands {
                bump(uses.entry(*v).or_default());
            }
        }
        operands.clear();
        block.term.operands(&mut operands);
        let args = block.term.targets().flat_map(|t| t.args.iter());
        for v in operands.iter().chain(args) {
            bump(uses.entry(*v).or_default());
        }
    }
    let count = |m: &HashMap<ValueId, usize>, v: ValueId| m.get(&v).copied().unwrap_or(0);
    let mut gone: HashMap<ValueId, Vec<ValueId>> = HashMap::default();
    for (closure, record) in closures {
        let Some(fields) = records.get(&record) else {
            continue;
        };
        if count(&uses, closure) == count(&releases, closure)
            && count(&uses, record) == count(&reads, record).saturating_add(1)
        {
            gone.insert(closure, Vec::new());
            gone.insert(record, fields.clone());
        }
    }
    if gone.is_empty() {
        return;
    }
    let mut renames: HashMap<ValueId, ValueId> = HashMap::default();
    for block in code.blocks_mut() {
        block.insts.retain(|inst| match inst {
            Inst::GetField {
                dest, agg, field, ..
            } => match gone.get(agg).and_then(|f| f.get(field.index())) {
                Some(v) => {
                    renames.insert(*dest, *v);
                    false
                }
                None => true,
            },
            Inst::DecRef { value } => !gone.contains_key(value),
            Inst::MakeStruct { dest, .. } | Inst::MakeClosure { dest, .. } => {
                !gone.contains_key(dest)
            }
            _ => true,
        });
    }
    let rename = |v: &mut ValueId| {
        if let Some(to) = renames.get(v) {
            *v = *to;
        }
    };
    for block in code.blocks_mut() {
        for inst in &mut block.insts {
            inst.operands_mut(rename);
        }
        match &mut block.term {
            Term::Branch { cond: v, .. } | Term::Switch { on: v, .. } | Term::Return(v) => {
                rename(v)
            }
            Term::Jump(_) | Term::Unreachable => {}
        }
        block
            .term
            .targets_mut()
            .flat_map(|t| t.args.iter_mut())
            .for_each(rename);
    }
}

/// Whether a value of type `t` holds no counts.
fn bump(n: &mut usize) {
    *n = n.saturating_add(1);
}

fn scalar(t: Type) -> bool {
    !matches!(t, Type::Ptr | Type::Agg(_))
}

/// A step's body, copied out of its function, with what the call it replaces
/// passed and answered.
struct Body {
    /// The step's blocks, its entry first. A body of one block answers the
    /// value its `Return` names; a body of more ends each way out in a
    /// `Return`, which becomes a jump to the rest of the caller's block.
    blocks: Vec<Block>,
    /// The type of each of the step's values.
    types: PerValue<Type>,
    /// What each of the step's values is called in the loop, where that is
    /// known already: each parameter the argument the call passed, and, for a
    /// body of one block, the answer the call's own.
    names: PerValue<Option<ValueId>>,
    /// The call's answer.
    dest: ValueId,
}

/// The most blocks a step may have to be copied: an `if` and its join, or a
/// `match` of a few arms. Its instructions still count against [`SMALL`].
const BLOCKS: usize = 4;

/// `g`'s body, if `f` may write it out in place of a call to it that passes
/// `args` and answers `dest`: at most [`BLOCKS`] blocks and [`SMALL`]
/// instructions, each jump forward, so the copy is no loop of its own.
fn small(f: &Func, g: &Func, dest: ValueId, args: &[ValueId]) -> Option<Body> {
    if f.unit != g.unit {
        return None;
    }
    let code = g
        .code()
        .or_ice("`lower` calls a step directly only where it has a body");
    let blocks = code.blocks();
    let insts: usize = blocks.iter().map(|b| b.insts.len()).sum();
    if blocks.len() > BLOCKS || insts > SMALL {
        return None;
    }
    let forward = code
        .iter()
        .all(|(b, block)| block.term.targets().all(|t| t.block > b));
    if !forward {
        return None;
    }
    let mut names = code.per_value(None);
    for (p, a) in code.entry().params.iter().zip(args) {
        *names.get_mut(*p) = Some(*a);
    }
    if let [Block {
        params,
        term: Term::Return(answer),
        ..
    }] = blocks
    {
        if params.contains(answer) {
            return None;
        }
        *names.get_mut(*answer) = Some(dest);
    }
    Some(Body {
        blocks: blocks.to_vec(),
        types: code.per_value_from(&mut PerValue::default(), |v| code.ty_of(v)),
        names,
        dest,
    })
}

/// Replaces the call at instruction `i` of block `b` with `body`. The value
/// the body answers takes the call's answer's name, so nothing that read it
/// changes.
///
/// A body of more than one block splits `b` at the call: `b` keeps what came
/// before and runs the step's entry, the step's other blocks follow it, and a
/// block taking the answer as its parameter runs the rest of `b`. They go in
/// right after `b`, so every block keeps its place in the order the backends
/// read loops by, where a jump to an earlier block is a way back.
fn splice(code: &mut Code, b: BlockId, i: usize, body: Body) {
    let Body {
        mut blocks,
        types,
        mut names,
        dest,
    } = body;
    let name = |code: &mut Code, names: &mut PerValue<Option<ValueId>>, v: &mut ValueId| {
        let to = match *names.get(*v) {
            Some(to) => to,
            None => code.value(*types.get(*v)),
        };
        *names.get_mut(*v) = Some(to);
        *v = to;
    };
    // Every value is a parameter or an instruction's result, and each is
    // named before it is read: parameters first, then the blocks in order,
    // which is an order every definition comes before its reads in, since
    // every jump goes forward.
    for block in blocks.iter_mut().skip(1) {
        for p in &mut block.params {
            name(code, &mut names, p);
        }
    }
    for block in &mut blocks {
        for inst in &mut block.insts {
            inst.operands_mut(|v| *v = names.get(*v).unwrap_or(*v));
            if let Some(r) = inst.results_mut() {
                name(code, &mut names, r);
            }
        }
        let rename = |v: &mut ValueId| *v = names.get(*v).unwrap_or(*v);
        match &mut block.term {
            Term::Branch { cond: v, .. } | Term::Switch { on: v, .. } | Term::Return(v) => {
                rename(v)
            }
            Term::Jump(_) | Term::Unreachable => {}
        }
        block
            .term
            .targets_mut()
            .flat_map(|t| t.args.iter_mut())
            .for_each(rename);
    }
    if let [only] = blocks.as_mut_slice() {
        let insts = std::mem::take(&mut only.insts);
        code.get_mut(b).insts.splice(i..=i, insts);
        return;
    }
    // The step's blocks after the entry, then the rest of `b`.
    let ids = code.open_after(b, blocks.len());
    let rest = *ids
        .last()
        .or_ice("a body of more than one block opens blocks");
    let mut entry = blocks.remove(0);
    for block in blocks.iter_mut().chain([&mut entry]) {
        for t in block.term.targets_mut() {
            // The step's entry has no jumps into it, so each target is a
            // later block of the step.
            t.block = *ids
                .get(t.block.index().wrapping_sub(1))
                .or_ice("a step's jump names one of its blocks");
        }
        if let Term::Return(v) = block.term {
            block.term = Term::Jump(Target::new(rest, vec![v]));
        }
    }
    let caller = code.get_mut(b);
    let tail = Block {
        params: vec![dest],
        insts: caller.insts.split_off(i.saturating_add(1)),
        term: std::mem::replace(&mut caller.term, entry.term),
    };
    caller.insts.pop();
    caller.insts.extend(entry.insts);
    blocks.push(tail);
    for (id, block) in ids.into_iter().zip(blocks) {
        *code.get_mut(id) = block;
    }
}
