//! Moving each `unbox` down to the branch that reads it.
//!
//! A match arm that takes a node apart moves every boxed child out as soon as
//! its tests pass (`lower`'s `unbox`), before the body branches:
//!
//! ```text
//! b2():
//!   v12 = unbox.#1.0 v0
//!   v13 = unbox.#1.4 v0
//!   branch v19, b6(), b7()
//! b6():
//!   v21 = call fn erase(v12, v1)
//!   v24 = make #1 (v21, v8, v9, v10, v13)
//!   ...
//! b7():
//!   v26 = call fn erase(v13, v1)
//!   v29 = make #1 (v12, v8, v9, v10, v26)
//! ```
//!
//! Each `unbox` reads the child's whole value out of its box and frees the
//! box or keeps it for reuse, so every step of a descent reads both children
//! though it goes down one. This pass puts a copy of the `unbox` at the start
//! of each block the branch goes to, and each copy keeps sinking the same
//! way. In `b6` above, `v13` is then read only to go back into a node, which
//! a backend can do by handing the box on as it is.
//!
//! # When it is sound
//!
//! An `unbox` takes the box's count, and every way out of the arm uses the
//! value or drops it, so a copy on each way runs exactly once per run of the
//! original. Until it runs, the arm holds the box instead of its contents,
//! which no one can tell apart: the box's count is the same, and so is the
//! count of everything in it. The pass moves an `unbox` only when:
//!
//!  * nothing after it in its block reads its value, the terminator and its
//!    edges included;
//!  * nothing after it in its block builds a value, which could have reused
//!    the box it frees;
//!  * each block the terminator goes to has no other way in, so a copy runs
//!    only where the original did;
//!  * each read of the value is in a block one of those dominates, so it can
//!    read that block's copy.
//!
//! Where a branch forks and joins again before the reads, [`leap`] moves the
//! `unbox` to the join instead, and it sinks on from there.

use crate::compiler::middle::ir::{self, BlockId, Code, EnumTy, Inst, PerBlock, ValueId};
use crate::compiler::semantics::types::{FieldId, Prim, VariantId};
use crate::hash::Map;

/// How a variant's field is held, for [`take_apart`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    /// Holds no counts.
    Plain,
    /// Held in the variant, and may hold counts.
    Counted,
    /// Behind a box of its own.
    Boxed,
}

/// The fields of each variant [`take_apart`] may meet, in order.
pub type Shapes = Map<(EnumTy, VariantId), Vec<Field>>;

/// Turns a value's release, where every count it holds was just taken again
/// through a read of its fields, into moving those fields out of it.
///
/// An arm that reads a node's children but uses the node itself on another
/// way out can't take the node apart, so `lower` takes a count on each child
/// it reads and releases the node where it dies:
///
/// ```text
/// b2():
///   v9 = payload.#1.0 v0
///   v13 = payload.#1.4 v0
///   incref v9
///   incref v13
///   branch v14, b3(), b4()
/// b3():
///   decref v9
///   decref v13
///   v16 = call fn split(v0, v1)
/// b4():
///   decref v0
///   ...
/// ```
///
/// Each child is a box's contents, so `incref v9` counts everything in it,
/// and `decref v0` then frees the box, uncounting it all again: a node is
/// freed and later allocated at every step. The `incref`s move to the blocks
/// the branch goes to, where `b3`'s cancel against its `decref`s, and `b4`'s
/// three become `v9' = unbox.#1.0 v0` and `v13' = unbox.#1.4 v0`, which free
/// only a box nothing else holds and hand on its contents' counts.
///
/// # When it is sound
///
/// `incref p; decref a`, for `p` a boxed field's contents, is what
/// `unbox` does: a unique box is freed and its contents keep their counts,
/// and a shared one gives its contents counts of their own and is released.
/// A field held in the variant is handed on the same way, by dropping the
/// `incref` with the `decref`. So the release becomes moves when every field
/// of the variant that may hold counts had its contents counted again in the
/// same block, before the `decref`, with nothing between that could give a
/// count away ([`harmless`]). The reads of the contents after the release
/// read the moved values instead.
///
/// An `incref` moves past the rest of its block only when that rest is
/// [`harmless`] and doesn't hand the value on, and only into blocks with no
/// other way in, so it still runs exactly once on every way it did. It is
/// moved only for a field, boxed or counted, of a value released somewhere.
pub fn take_apart(code: &mut Code, shapes: &Shapes) {
    if shapes.is_empty() {
        return;
    }
    let mut from: Map<ValueId, (ValueId, EnumTy, VariantId, FieldId)> = Map::default();
    for (_, block) in code.iter() {
        for inst in &block.insts {
            if let Inst::GetPayload {
                dest,
                agg,
                ty,
                variant,
                field,
            } = *inst
            {
                let held = shapes
                    .get(&(ty, variant))
                    .and_then(|f| f.get(field.index()))
                    .is_some_and(|k| *k != Field::Plain);
                if held {
                    from.insert(dest, (agg, ty, variant, field));
                }
            }
        }
    }
    sink_increfs(code, &from);
    cancel(code);
    release_as_moves(code, shapes, &from);
}

/// Moves each `incref` of a value in `from` down past its block's branch.
fn sink_increfs(code: &mut Code, from: &Map<ValueId, (ValueId, EnumTy, VariantId, FieldId)>) {
    let preds = code.preds();
    let mut work: Vec<BlockId> = code.iter().map(|(b, _)| b).collect();
    while let Some(b) = work.pop() {
        let block = code.get(b);
        let targets: Vec<BlockId> = block.term.targets().map(|t| t.block).collect();
        if targets.is_empty() || !targets.iter().all(|t| preds.get(*t).as_slice() == [b]) {
            continue;
        }
        let tail = block
            .insts
            .iter()
            .rposition(|x| !harmless(x))
            .map_or(0, |i| i.saturating_add(1));
        let moving: Vec<usize> = (tail..block.insts.len())
            .filter(|i| match block.insts.get(*i) {
                Some(Inst::IncRef { value }) => {
                    from.contains_key(value) && !term_reads(&block.term, *value)
                }
                _ => false,
            })
            .collect();
        // Only where every block gone to first gives back one of the counts
        // or releases the value they were read from, so each copy cancels or
        // becomes a move instead of just being written twice.
        let values: Vec<ValueId> = moving
            .iter()
            .filter_map(|i| block.insts.get(*i).and_then(counted))
            .flat_map(|p| [Some(p), from.get(&p).map(|x| x.0)])
            .flatten()
            .collect();
        let pays = |t: &BlockId| {
            let first = code.get(*t).insts.iter().find(|x| !harmless(x));
            first
                .and_then(released)
                .is_some_and(|v| values.contains(&v))
        };
        if moving.is_empty() || !targets.iter().all(pays) {
            continue;
        }
        let mut moved = Vec::with_capacity(moving.len());
        let insts = &mut code.get_mut(b).insts;
        for i in moving.into_iter().rev() {
            moved.push(insts.remove(i));
        }
        moved.reverse();
        for t in targets {
            let into = &mut code.get_mut(t).insts;
            for (k, inst) in moved.iter().enumerate() {
                into.insert(k, inst.clone());
            }
            work.push(t);
        }
    }
}

/// Deletes each `incref` that a `decref` of the same value later in its block
/// gives back, with only [`harmless`] instructions between.
fn cancel(code: &mut Code) {
    for block in code.blocks_mut() {
        let mut i = 0;
        while i < block.insts.len() {
            let Some(Inst::IncRef { value }) = block.insts.get(i) else {
                i = i.saturating_add(1);
                continue;
            };
            let value = *value;
            let rest = block.insts.get(i.saturating_add(1)..).unwrap_or_default();
            let found = rest
                .iter()
                .position(|x| !harmless(x))
                .filter(|k| matches!(rest.get(*k), Some(Inst::DecRef { value: v }) if *v == value));
            match found {
                Some(k) => {
                    block.insts.remove(i.saturating_add(1).saturating_add(k));
                    block.insts.remove(i);
                }
                None => i = i.saturating_add(1),
            }
        }
    }
}

/// [`take_apart`]'s last step: each `decref` that the `incref`s before it
/// make a move of its fields.
fn release_as_moves(
    code: &mut Code,
    shapes: &Shapes,
    from: &Map<ValueId, (ValueId, EnumTy, VariantId, FieldId)>,
) {
    let mut dom = None;
    let blocks: Vec<BlockId> = code.iter().map(|(b, _)| b).collect();
    for b in blocks {
        let mut k = 0;
        while k < code.get(b).insts.len() {
            if let Some(done) = release_at(code, shapes, from, (b, k), &mut dom) {
                k = done;
            } else {
                k = k.saturating_add(1);
            }
        }
    }
}

/// [`release_as_moves`] at instruction `k` of `b`: the index past the moves
/// it wrote there, or `None` where it leaves the instruction as it is.
fn release_at(
    code: &mut Code,
    shapes: &Shapes,
    from: &Map<ValueId, (ValueId, EnumTy, VariantId, FieldId)>,
    (b, k): (BlockId, usize),
    dom: &mut Option<ir::Dominance>,
) -> Option<usize> {
    let insts = &code.get(b).insts;
    let Some(Inst::DecRef { value: a }) = insts.get(k) else {
        return None;
    };
    let a = *a;
    // The `incref`s right before the `decref`, and the fields they count.
    let mut fields: Map<FieldId, (usize, ValueId)> = Map::default();
    let mut shape: Option<(EnumTy, VariantId)> = None;
    for i in (0..k).rev() {
        let x = insts.get(i)?;
        if !harmless(x) {
            break;
        }
        if let Inst::IncRef { value } = x {
            if let Some(&(_, e, v, f)) = from.get(value).filter(|x| x.0 == a) {
                // Payloads of one value read in one block are of one variant,
                // the one its tag was tested for.
                shape = Some((e, v));
                fields.insert(f, (i, *value));
            }
        }
    }
    let (e, v) = shape?;
    let kinds = shapes.get(&(e, v))?;
    if !kinds.contains(&Field::Boxed) {
        return None;
    }
    // A boxed field moves out; a field held in the variant hands on its
    // count by dropping its own `incref`. Either needs one.
    let mut drop: Vec<usize> = Vec::new();
    let mut moves: Vec<(FieldId, ValueId)> = Vec::new();
    for (n, kind) in kinds.iter().enumerate() {
        let f = FieldId::declared(n);
        if *kind != Field::Plain {
            let (i, p) = *fields.get(&f)?;
            drop.push(i);
            if *kind == Field::Boxed {
                moves.push((f, p));
            }
        }
    }
    let dom = dom.get_or_insert_with(|| ir::dominators(code));
    drop.push(k);
    drop.sort_unstable();
    let at = k.saturating_add(1).saturating_sub(drop.len());
    let insts = &mut code.get_mut(b).insts;
    for i in drop.into_iter().rev() {
        insts.remove(i);
    }
    let mut renames = Vec::with_capacity(moves.len());
    for (n, (f, p)) in moves.into_iter().enumerate() {
        let ty = code.ty_of(p);
        let dest = code.value(ty);
        code.get_mut(b).insts.insert(
            at.saturating_add(n),
            Inst::Unbox {
                dest,
                agg: a,
                ty: e,
                variant: v,
                field: f,
            },
        );
        renames.push((p, dest));
    }
    let past = at.saturating_add(renames.len());
    for (id, block) in code.blocks_mut().iter_mut().enumerate() {
        let here = id == b.index();
        if !here && !dom.dominates(b.index(), id) {
            continue;
        }
        let start = if here { past } else { 0 };
        for x in block.insts.iter_mut().skip(start) {
            for (p, d) in &renames {
                x.rename(*p, *d);
            }
        }
        for (p, d) in &renames {
            block.term.rename(*p, *d);
        }
    }
    Some(past)
}

/// The value `x` counts again, if it's an `incref`.
fn counted(x: &Inst) -> Option<ValueId> {
    match x {
        Inst::IncRef { value } => Some(*value),
        _ => None,
    }
}

/// The value `x` releases, if it's a `decref`.
fn released(x: &Inst) -> Option<ValueId> {
    match x {
        Inst::DecRef { value } => Some(*value),
        _ => None,
    }
}

/// Whether `x` neither gives a count away nor releases one, so an `incref`
/// may move past it and a `decref` may follow it unchanged.
fn harmless(x: &Inst) -> bool {
    match x {
        Inst::Const { .. }
        | Inst::Unary { .. }
        | Inst::GetField { .. }
        | Inst::GetPayload { .. }
        | Inst::GetTag { .. }
        | Inst::ArrayLen { .. }
        | Inst::IncRef { .. } => true,
        Inst::Binary { prim, .. } => !matches!(prim, Prim::Str | Prim::Template),
        _ => false,
    }
}

/// Sinks every `unbox` in `code` as far as [the module docs](self) allow,
/// in a function that puts an unboxed value back into a node: elsewhere no
/// copy could hand its box on.
pub fn sink(code: &mut Code) {
    let mut work: Vec<BlockId> = Vec::new();
    let mut made: Vec<ValueId> = Vec::new();
    for (b, block) in code.iter() {
        for inst in &block.insts {
            if let Inst::Unbox { dest, .. } = inst {
                made.push(*dest);
                work.push(b);
            }
        }
    }
    let rebuilt = code.iter().any(|(_, block)| {
        block.insts.iter().any(
            |x| matches!(x, Inst::MakeEnum { fields, .. } if fields.iter().any(|f| made.contains(f))),
        )
    });
    if !rebuilt {
        return;
    }
    work.dedup();
    let mut readers = readers(code, &made);
    let preds = code.preds();
    let dom = ir::dominators(code);
    while let Some(b) = work.pop() {
        // Last first, so a move leaves the places of those before it alone.
        let unboxes: Vec<(usize, ValueId, Unbox)> = code
            .get(b)
            .insts
            .iter()
            .enumerate()
            .filter_map(|(i, x)| match *x {
                Inst::Unbox {
                    dest,
                    agg,
                    ty,
                    variant,
                    field,
                } => Some((i, dest, (agg, ty, variant, field))),
                _ => None,
            })
            .rev()
            .collect();
        for (i, d, inst) in unboxes {
            work.extend(sink_one(
                code,
                (b, i, d, inst),
                &mut readers,
                (&preds, &dom),
            ));
        }
    }
}

/// What an `unbox` reads: the value, its enum, variant and field.
type Unbox = (ValueId, EnumTy, VariantId, FieldId);

/// Moves the `unbox` of `what` at `i` in `b`, defining `d`, into each block
/// `b` goes to, where the module docs allow it, or [`leap`]s it to where its
/// reads join. The blocks it moved to.
fn sink_one(
    code: &mut Code,
    (b, i, d, what): (BlockId, usize, ValueId, Unbox),
    readers: &mut Map<ValueId, Vec<BlockId>>,
    (preds, dom): (&PerBlock<Vec<BlockId>>, &ir::Dominance),
) -> Vec<BlockId> {
    let block = code.get(b);
    let after = block.insts.get(i.saturating_add(1)..).unwrap_or_default();
    let can_sink_after = after
        .iter()
        .all(|x| buri_kernel::rc_opt::can_sink_unbox_past(builds(x), false, reads(x, d), false));
    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on unbox-sinking guard"
    )]
    match can_sink_after & (!term_reads(&block.term, d)) {
        true => {}
        false => return Vec::new(),
    }
    // Every `unbox` has a reader, since its value holds counts something must
    // give back; with no reader in `b`, the terminator goes somewhere.
    let targets: Vec<BlockId> = block.term.targets().map(|t| t.block).collect();
    let owner = |u: BlockId| {
        targets
            .iter()
            .copied()
            .find(|t| dom.dominates(t.index(), u.index()))
    };
    let uses = readers.get(&d).cloned().unwrap_or_default();
    if !targets.iter().all(|t| preds.get(*t).as_slice() == [b])
        || uses.iter().any(|u| owner(*u).is_none())
    {
        return leap(code, (b, i), &uses, (preds, dom))
            .into_iter()
            .collect();
    }
    readers.remove(&d);
    code.get_mut(b).insts.remove(i);
    let ty = code.ty_of(d);
    for t in targets.iter().copied() {
        let nd = code.value(ty);
        let (agg, e, variant, field) = what;
        code.get_mut(t).insts.insert(
            0,
            Inst::Unbox {
                dest: nd,
                agg,
                ty: e,
                variant,
                field,
            },
        );
        let mine: Vec<BlockId> = uses
            .iter()
            .copied()
            .filter(|u| owner(*u) == Some(t))
            .collect();
        for u in &mine {
            let block = code.get_mut(*u);
            for x in &mut block.insts {
                x.rename(d, nd);
            }
            block.term.rename(d, nd);
        }
        readers.insert(nd, mine);
    }
    targets
}

/// Moves the `unbox` at `i` in `b`, of a field of `agg`, to the start of the
/// block `j` its reads first share, where the blocks between are a fork that
/// joins again, as `isRed(a)` does inline:
///
/// ```text
/// b12():
///   v93 = unbox.#1.4 v0
///   branch v52, b17(), b16()
/// b16():  jump b15(false)
/// b17():  branch v56, b18(), b16()
/// b18():  jump b15(true)
/// b15(v49: i1):
///   branch v49, b19(), b20()
/// ```
///
/// `j` is the block that `b` dominates, that dominates every read, and that
/// every other such block dominates. No block between reads the value: each
/// is reached from `b` without passing `j`, which every read is behind. Each
/// is reached only from `b` or from another between, and so is `j`, so `j` is
/// entered once for each run of `b` and the `unbox` runs there exactly once
/// on every way it ran before. That holds because no loop the lowering
/// writes reads the value: a list walk reads its list and calls its closure,
/// never reading a node made before it. So no loop holds `j`. The blocks
/// between may read the node: what they read, the `unbox` that ran before
/// them didn't free. From `j` it keeps sinking.
fn leap(
    code: &mut Code,
    (b, i): (BlockId, usize),
    uses: &[BlockId],
    (preds, dom): (&PerBlock<Vec<BlockId>>, &ir::Dominance),
) -> Option<BlockId> {
    let candidates: Vec<BlockId> = code
        .iter()
        .map(|(c, _)| c)
        .filter(|c| {
            *c != b
                && dom.dominates(b.index(), c.index())
                && uses.iter().all(|u| dom.dominates(c.index(), u.index()))
        })
        .collect();
    let j = candidates.iter().copied().find(|c| {
        candidates
            .iter()
            .all(|o| dom.dominates(o.index(), c.index()))
    })?;
    let mut between: Vec<BlockId> = Vec::new();
    let mut work: Vec<BlockId> = code.get(b).term.targets().map(|t| t.block).collect();
    while let Some(c) = work.pop() {
        if c == j || between.contains(&c) {
            continue;
        }
        let block = code.get(c);
        block.term.targets().next()?;
        between.push(c);
        work.extend(block.term.targets().map(|t| t.block));
    }
    let inside = |p: &BlockId| *p == b || between.contains(p);
    crate::diagnostics::invariant(
        between
            .iter()
            .chain([&j])
            .all(|c| preds.get(*c).iter().all(inside)),
        "no lowered loop holds the block an unbox leaps to",
    );
    let inst = code.get_mut(b).insts.remove(i);
    code.get_mut(j).insts.insert(0, inst);
    Some(j)
}

/// The blocks that read each value in `made`, each once.
fn readers(code: &Code, made: &[ValueId]) -> Map<ValueId, Vec<BlockId>> {
    let mut out: Map<ValueId, Vec<BlockId>> = made.iter().map(|d| (*d, Vec::new())).collect();
    let mut ops: Vec<ValueId> = Vec::new();
    for (b, block) in code.iter() {
        ops.clear();
        for x in &block.insts {
            x.operands(&mut ops);
        }
        block.term.operands(&mut ops);
        ops.extend(block.term.targets().flat_map(|t| t.args.iter().copied()));
        for v in &ops {
            if let Some(blocks) = out.get_mut(v) {
                if blocks.last() != Some(&b) {
                    blocks.push(b);
                }
            }
        }
    }
    out
}

fn reads(x: &Inst, d: ValueId) -> bool {
    let mut ops = Vec::new();
    x.operands(&mut ops);
    ops.contains(&d)
}

/// Whether `term` hands `d` to a block. Its own operands are a branch's or a
/// switch's scalar, never a value with counts, and a `return` has no target a
/// value could move to.
fn term_reads(term: &ir::Term, d: ValueId) -> bool {
    term.targets().any(|t| t.args.contains(&d))
}

/// Whether `x` builds a value that may take a box an `unbox` before it freed.
fn builds(x: &Inst) -> bool {
    matches!(
        x,
        Inst::MakeStruct { .. }
            | Inst::MakeEnum { .. }
            | Inst::MakeArray { .. }
            | Inst::MakeClosure { .. }
    )
}
