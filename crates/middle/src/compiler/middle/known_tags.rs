//! A switch on the tag of a variant the block before it made, made a jump to
//! that variant's arm.
//!
//! ```text
//! b2():
//!   v10 = ge.U64 v6, v9
//!   branch v10, b4(), b3()
//! b3():
//!   v12 = elem v4, v6
//!   v13 = make #0 (v12)
//!   jump b5(v13)
//! b4():
//!   v14 = make #1 ()
//!   jump b5(v14)
//! b5(v11):
//!   v16 = tag v11
//!   switch v16, [1 -> b7(), 0 -> b8()]
//! b8():
//!   v17 = payload.#0.0 v11
//! ```
//!
//! A `match` on a list's `get` tests a tag the branch before it already
//! knew. Here `b3` jumps to `b8` and `b4` to `b7`, `b8` reads `v12` where it
//! read `v17`, and `v13`, `v14` and `b5` go. So what the branch learned
//! reaches the arm: [`super::narrow`] drops the check on an index's step past
//! it, and a loop through a `get` leaves by the branch that tests its index.
//!
//! **When.** The switch's block has one parameter and reads it only for its
//! tag. Every edge into it passes a variant the block it leaves made, and no
//! two lead to the same arm. Every other read of the parameter is a payload
//! of that variant in the arm's own block. So no variant is left to make, and
//! no count moves.
//!
//! Lowering gives each arm a block of its own that takes no arguments, and
//! no pass before this one jumps to an arm, so an arm's only way in is the
//! switch.

use crate::compiler::middle::ir::{
    self, BlockId, Code, Inst, PerBlock, PerValue, Target, Term, ValueId,
};

/// A switch of the [`shape`] whose every edge in passes a variant the block
/// it leaves made, each leading to an arm of its own.
struct Switch {
    b: BlockId,
    p: ValueId,
    tag: ValueId,
    /// Each variant passed in, the arm it leads to, and its fields.
    moves: Vec<Move>,
    /// Whether nothing but the switch and payloads read the parameter or the
    /// tag.
    alone: bool,
    /// Each payload read of the parameter: its value, its block, and the
    /// variant and field it names.
    payloads: Vec<(ValueId, BlockId, u64, usize)>,
}

/// A variant passed to a switch: the value, its index, its fields and the arm
/// it leads to.
type Move = (ValueId, u64, Vec<ValueId>, Target);

/// Threads every switch [the module docs](self) license.
pub fn run(code: &mut Code) {
    // Each switch of the shape, by block.
    let mut shapes: Vec<_> = code
        .iter()
        .skip(1)
        .filter_map(|(b, block)| shape(block).map(|s| (b, s, Some(Vec::new()))))
        .collect();
    if shapes.is_empty() {
        return;
    }
    let mut at: PerBlock<Option<usize>> = code.per_block(None);
    for (i, (b, _, _)) in shapes.iter().enumerate() {
        *at.get_mut(*b) = Some(i);
    }
    // The variant each edge in passes, made in the block it leaves, and its
    // arm. One that passes anything else rules its switch out.
    for (_, block) in code.iter() {
        for t in block.term.targets() {
            let Some((_, (_, _, cases, default), moves)) =
                (*at.get(t.block)).and_then(|i| shapes.get_mut(i))
            else {
                continue;
            };
            let made = t.args.iter().map(|a| {
                block.insts.iter().rev().find_map(|inst| match inst {
                    Inst::MakeEnum {
                        dest,
                        variant,
                        fields,
                        ..
                    } if dest == a => Some((*a, variant.index() as u64, fields.clone())),
                    _ => None,
                })
            });
            let arm = |variant: u64| {
                cases
                    .iter()
                    .find(|(v, _)| *v == variant)
                    .map(|(_, t)| t)
                    .or(*default)
            };
            let found: Option<Vec<Move>> = made
                .map(|m| m.and_then(|(a, v, f)| arm(v).map(|to| (a, v, f, to.clone()))))
                .collect();
            *moves = moves.take().zip(found).map(|(mut m, f)| {
                m.extend(f);
                m
            });
        }
    }
    let mut switches: Vec<Switch> = shapes
        .into_iter()
        .filter_map(|(b, (p, tag, _, _), moves)| {
            moves.filter(|m| !shared(m)).map(|moves| Switch {
                b,
                p,
                tag,
                moves,
                alone: true,
                payloads: Vec::new(),
            })
        })
        .collect();
    if switches.is_empty() {
        return;
    }
    // Which switch each parameter and tag is.
    let mut of: PerValue<Option<usize>> = code.per_value(None);
    for (i, s) in switches.iter().enumerate() {
        *of.get_mut(s.p) = Some(i);
        *of.get_mut(s.tag) = Some(i);
    }
    let mut reads = Vec::new();
    for (id, block) in code.iter() {
        reads.clear();
        for inst in &block.insts {
            match inst {
                Inst::GetPayload {
                    dest,
                    agg,
                    variant,
                    field,
                    ..
                } if of.get(*agg).is_some() => {
                    let s = (*of.get(*agg)).and_then(|i| switches.get_mut(i));
                    s.into_iter().for_each(|s| {
                        s.payloads
                            .push((*dest, id, variant.index() as u64, field.index()))
                    });
                }
                _ => inst.operands(&mut reads),
            }
        }
        // A switch's own block reads its parameter for the tag, and the tag
        // for the switch. An edge reads what it passes wherever it goes.
        let own = (*at.get(id)).and_then(|_| switches.iter().position(|s| s.b == id));
        block.term.operands(&mut reads);
        let passed = block.term.targets().flat_map(|t| &t.args);
        for (v, edge) in reads
            .iter()
            .map(|v| (v, false))
            .chain(passed.map(|v| (v, true)))
        {
            let i = *of.get(*v);
            if i.is_some() & (edge | (i != own)) {
                i.and_then(|i| switches.get_mut(i))
                    .into_iter()
                    .for_each(|s| s.alone = false);
            }
        }
    }
    // The jumps each switch becomes, by the variant passed, and each payload
    // folded into the field it was made from.
    let fold = |moves: &[Move], (dest, at, variant, field): (ValueId, BlockId, u64, usize)| {
        moves
            .iter()
            .filter(|(_, v, _, t)| (*v == variant) & (t.block == at))
            .find_map(|(_, _, f, _)| f.get(field))
            .map(|f| (dest, *f))
    };
    let mut jumps: Vec<(BlockId, Vec<(ValueId, Target)>)> = Vec::new();
    let mut folds: PerValue<Option<ValueId>> = code.per_value(None);
    for s in switches.iter().filter(|s| s.alone) {
        let folded: Option<Vec<(ValueId, ValueId)>> =
            s.payloads.iter().map(|x| fold(&s.moves, *x)).collect();
        for (dest, f) in folded.iter().flatten() {
            *folds.get_mut(*dest) = Some(*f);
        }
        let m = s.moves.iter().map(|(a, _, _, t)| (*a, t.clone()));
        jumps.extend(folded.map(|_| (s.b, m.collect())));
    }
    if jumps.is_empty() {
        return;
    }
    apply(code, &jumps, &folds);
    code.retain_reachable();
}

/// Whether two of `moves` lead to the same arm.
fn shared(moves: &[Move]) -> bool {
    moves
        .iter()
        .enumerate()
        .any(|(i, (_, _, _, t))| moves.iter().take(i).any(|(_, _, _, u)| u.block == t.block))
}

/// Retargets each edge into a threaded switch to its variant's arm, reads
/// each folded payload's field in its place, and drops each variant nothing
/// reads any more.
fn apply(
    code: &mut Code,
    jumps: &[(BlockId, Vec<(ValueId, Target)>)],
    folds: &PerValue<Option<ValueId>>,
) {
    let field = |v: &mut ValueId| {
        while let Some(f) = *folds.get(*v) {
            *v = f;
        }
    };
    // Each variant passed to a threaded switch is kept only if something
    // still reads it.
    let mut kept = code.per_value(true);
    for a in jumps.iter().flat_map(|(_, m)| m).map(|(a, _)| *a) {
        *kept.get_mut(a) = false;
    }
    let mut reads = Vec::new();
    for i in 0..code.blocks().len() {
        let block = code.get_mut(BlockId::at(i));
        block.insts.retain(
            |inst| !matches!(inst, Inst::GetPayload { dest, .. } if folds.get(*dest).is_some()),
        );
        block.insts.iter_mut().for_each(|i| i.operands_mut(field));
        retarget(&mut block.term, field);
        for t in block.term.targets_mut() {
            let to = jumps
                .iter()
                .filter(|(b, _)| *b == t.block)
                .flat_map(|(_, m)| m)
                .find(|(a, _)| t.args == [*a]);
            *t = to.map_or_else(|| t.clone(), |(_, to)| to.clone());
        }
        reads.clear();
        block.insts.iter().for_each(|i| i.operands(&mut reads));
        block.term.operands(&mut reads);
        reads.extend(block.term.targets().flat_map(|t| t.args.iter().copied()));
        reads.iter().for_each(|v| *kept.get_mut(*v) = true);
    }
    let dead = |inst: &Inst| matches!(inst, Inst::MakeEnum { dest, .. } if !*kept.get(*dest));
    for i in 0..code.blocks().len() {
        code.get_mut(BlockId::at(i))
            .insts
            .retain(|inst| !dead(inst));
    }
}

/// A block's one parameter, the tag it reads, and the switch's cases and
/// default.
type Shape<'a> = (ValueId, ValueId, &'a [(u64, Target)], Option<&'a Target>);

/// The [`Shape`] of `block`, where it reads its one parameter only for the
/// tag its switch tests.
fn shape(block: &ir::Block) -> Option<Shape<'_>> {
    let ([p], [Inst::GetTag { dest, agg, .. }], Term::Switch { on, cases, default }) =
        (&block.params[..], &block.insts[..], &block.term)
    else {
        return None;
    };
    (agg == p && on == dest).then_some((*p, *dest, cases, default.as_ref()))
}

/// Swaps each value `term` reads, its edges' arguments included.
fn retarget(term: &mut Term, mut swap: impl FnMut(&mut ValueId)) {
    match term {
        Term::Branch { cond: v, .. } | Term::Switch { on: v, .. } | Term::Return(v) => swap(v),
        Term::Jump(_) | Term::Unreachable => {}
    }
    for t in term.targets_mut() {
        t.args.iter_mut().for_each(&mut swap);
    }
}
