//! Cancelling an `incref` against a later `decref` of the same counts.
//!
//! `middle::rc` plans counts on the tree, one expression at a time, so a
//! function that reads a field of a struct it owns and then lets the struct
//! go pays twice: the read takes a count of its own, and the struct's drop
//! gives the struct's back a few instructions later.
//!
//! ```text
//! v15 = field.0 v1
//! incref v15
//! v16 = call core_list$replaceAt(v15, …)
//! v18 = field.0 v1
//! decref v18
//! ```
//!
//! The pair costs two count updates, and worse, the call between them sees
//! the list shared and copies it. `v15` and `v18` are the same list, so the
//! read can take the struct's count instead. This pass deletes both halves.
//!
//! # When it is sound
//!
//! Deleting the pair moves the struct's count to the value the `incref` was
//! for, so between the two the block is held once rather than twice. Within
//! one block, that is safe when:
//!
//!  * the `decref` releases exactly what the `incref` retained: the same
//!    value, even one read out of a list, or the same field path of the same
//!    value;
//!  * nothing between them can give that count away and then touch the
//!    value again. Any use of the value, or of something read out of it or
//!    holding it, other than a read that takes no count — a field, a payload,
//!    a tag, a length, an element — or another `incref`, may give it away:
//!    passing it on, or releasing a struct that holds it. After such a use,
//!    only the `decref` may touch the value, and that one use may name it
//!    only once. "Holding it" runs both ways: a value built out of others
//!    (a block parameter, a struct, an enum) is held by whatever holds what
//!    it was built from, so releasing the list an element came out of is a
//!    use of an `Option` that wraps the element ([`Paths::within`]). A
//!    number or a flag read out of it holds no count, so adding one up is no
//!    use.
//!
//! Past the `decref`, nothing changes: the value had only the `incref`'s
//! count there before, and it has only the struct's now.

use crate::compiler::middle::ir::{Block, BlockId, Code, Inst, PerValue, Term, Type, ValueId};
use crate::compiler::semantics::types::FuncIdx;
use crate::hash::Map;

/// One step of a path from a value to what it was read out of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Field(usize),
    Payload(usize, usize),
    /// Some element of a list.
    Elem,
}

/// Where a value was read from: the value at the root, and the steps, which
/// are `len` steps of [`Paths::steps`] from `start`.
///
/// A slice reads its list's elements, so it shares its list's path, and a
/// path through an element or a slice names more than one value.
#[derive(Clone, Copy)]
struct Path {
    root: ValueId,
    start: u32,
    len: u32,
    /// Whether the path names one value: no element and no slice on it.
    exact: bool,
}

impl Path {
    /// The path of a value read out of nothing.
    fn root(v: ValueId) -> Path {
        Path {
            root: v,
            start: 0,
            len: 0,
            exact: true,
        }
    }
}

/// Deletes every `incref`/`decref` pair in `code` that [the module
/// docs](self) license.
pub fn cancel(code: &mut Code, lent: &dyn Fn(FuncIdx) -> Option<usize>) {
    join(code);
    sink_increfs(code);
    // Most functions have no block with an `incref` before a `decref`, and
    // for those there is nothing to build.
    if !code.blocks().iter().any(pairable) {
        return;
    }
    let paths = Paths::new(code, lent);
    let mut scratch = Scratch::default();
    // The instructions already paired. An `incref` is never a `decref`
    // already paired: it pairs only with a `decref` after it.
    let mut gone: Vec<bool> = Vec::new();
    for block in code.blocks_mut() {
        if !pairable(block) {
            continue;
        }
        gone.clear();
        gone.resize(block.insts.len(), false);
        let mut any = false;
        for (i, inst) in block.insts.iter().enumerate() {
            let Inst::IncRef { value: x } = inst else {
                continue;
            };
            if let Some(j) = partner(&block.insts, &gone, i, *x, &paths, &mut scratch) {
                // `j` is past `i`, so this marks the two of them.
                for g in gone
                    .iter_mut()
                    .skip(i)
                    .step_by(j.saturating_sub(i).max(1))
                    .take(2)
                {
                    *g = true;
                }
                any = true;
            }
        }
        if any {
            let mut k = 0usize;
            block.insts.retain(|_| {
                let keep = !gone.get(k).copied().unwrap_or(false);
                k = k.saturating_add(1);
                keep
            });
        }
    }
}

/// Moves each block into the block before it, where a jump is its only way
/// in, the jump's block has an `incref` and it has a `decref`: so a count
/// taken on the way to a join that releases it pairs. A loop's `None` arm
/// that answers the list a `match` read is such an `incref` and `decref`.
fn join(code: &mut Code) {
    let has = |b: &Block, inc: bool| {
        (b.insts.iter()).any(|i| {
            matches!(
                (i, inc),
                (Inst::IncRef { .. }, true) | (Inst::DecRef { .. }, false)
            )
        })
    };
    if !(code.blocks().iter()).any(|b| matches!(b.term, Term::Jump(_)) && has(b, true)) {
        return;
    }
    let preds = code.preds();
    let mut renamed: Map<ValueId, ValueId> = Map::default();
    // Whether a block moved, which leaves its old place empty.
    let mut moved_any = false;
    for a in 0..code.blocks().len() {
        while let Some(Term::Jump(t)) = code.blocks().get(a).map(|b| &b.term) {
            let b = t.block;
            // Every block is reachable here and only the entry has no way
            // in, so a block whose one way in is a jump is neither the entry
            // nor the jump's own block.
            let joins = preds.get(b).len() == 1
                && has(code.get(BlockId::at(a)), true)
                && has(code.get(b), false);
            if !joins {
                break;
            }
            moved_any = true;
            let args = t.args.clone();
            let moved = std::mem::replace(
                code.get_mut(b),
                Block {
                    params: Vec::new(),
                    insts: Vec::new(),
                    term: Term::Unreachable,
                },
            );
            renamed.extend(moved.params.iter().copied().zip(args));
            let into = code.get_mut(BlockId::at(a));
            into.insts.extend(moved.insts);
            into.term = moved.term;
        }
    }
    if !moved_any {
        return;
    }
    // A parameter passed its own block's parameter reads through both.
    let to = |v: &mut ValueId| {
        while let Some(r) = renamed.get(&*v) {
            *v = *r;
        }
    };
    for block in code.blocks_mut() {
        for inst in &mut block.insts {
            inst.operands_mut(to);
        }
        match &mut block.term {
            Term::Branch { cond: v, .. } | Term::Switch { on: v, .. } | Term::Return(v) => to(v),
            Term::Jump(_) | Term::Unreachable => {}
        }
        for t in block.term.targets_mut() {
            t.args.iter_mut().for_each(to);
        }
    }
    code.retain_reachable();
}

/// Whether `inst` is pure, cannot abort, and does not touch refcounts, so an
/// `incref` can sink past it across a branch into single-predecessor targets.
fn sink_pure(inst: &Inst) -> bool {
    match inst {
        Inst::Const { .. }
        | Inst::GetField { .. }
        | Inst::GetPayload { .. }
        | Inst::GetTag { .. }
        | Inst::ArrayLen { .. } => true,
        Inst::Binary { op, prim, .. } => {
            op.is_comparison()
                && !matches!(
                    prim,
                    crate::compiler::semantics::types::Prim::Str
                        | crate::compiler::semantics::types::Prim::Template
                )
        }
        Inst::Unary { op, .. } => matches!(op, crate::compiler::middle::ir::UnOp::Not),
        _ => false,
    }
}

/// Sinks trailing `incref`s across a `Branch`/`Switch` into single-predecessor
/// successors when at least one successor begins with a `decref`, so `cancel`
/// or backend unpack-drop can fold them instead of touching refcounts on every
/// branch.
fn sink_increfs(code: &mut Code) {
    let has_branch_inc = code.blocks().iter().any(|b| {
        matches!(b.term, Term::Branch { .. } | Term::Switch { .. })
            && b.insts.iter().any(|i| matches!(i, Inst::IncRef { .. }))
    });
    if !has_branch_inc {
        return;
    }
    let preds = code.preds();
    for a in 0..code.blocks().len() {
        let term = &code.get(BlockId::at(a)).term;
        if !matches!(term, Term::Branch { .. } | Term::Switch { .. }) {
            continue;
        }
        let targets: Vec<BlockId> = term.targets().map(|t| t.block).collect();
        if targets.len() < 2 {
            continue;
        }
        let unique = targets.iter().enumerate().all(|(idx, &t)| {
            preds.get(t).len() == 1 && targets.iter().take(idx).all(|&prev| prev != t)
        });
        if !unique {
            continue;
        }
        let wants_sink = targets.iter().any(|&t| {
            code.get(t)
                .insts
                .iter()
                .take_while(|i| {
                    matches!(i, Inst::DecRef { .. } | Inst::IncRef { .. }) || sink_pure(i)
                })
                .any(|i| matches!(i, Inst::DecRef { .. }))
        });
        if !wants_sink {
            continue;
        }
        let mut sunk_indices = Vec::new();
        let mut sunk_values = Vec::new();
        for (i, inst) in code.get(BlockId::at(a)).insts.iter().enumerate().rev() {
            match inst {
                Inst::IncRef { value } => {
                    sunk_indices.push(i);
                    sunk_values.push(*value);
                }
                _ if sink_pure(inst) => {}
                _ => break,
            }
        }
        if sunk_indices.is_empty() {
            continue;
        }
        sunk_values.reverse();
        let mut drop_pos = sunk_indices.len();
        let mut k = 0usize;
        code.get_mut(BlockId::at(a)).insts.retain(|_| {
            let remove = drop_pos.checked_sub(1).and_then(|i| sunk_indices.get(i)) == Some(&k);
            if remove {
                drop_pos = drop_pos.saturating_sub(1);
            }
            k = k.saturating_add(1);
            !remove
        });
        for t in targets {
            let insts = &mut code.get_mut(t).insts;
            let prefix = sunk_values.iter().map(|&value| Inst::IncRef { value });
            insts.splice(0..0, prefix);
        }
    }
}

/// Whether a block has an `incref` with a `decref` after it.
fn pairable(block: &Block) -> bool {
    let mut inc = false;
    for inst in &block.insts {
        match inst {
            Inst::IncRef { .. } => inc = true,
            Inst::DecRef { .. } if inc => return true,
            _ => {}
        }
    }
    false
}

/// How many instructions past an `incref` its `decref` is looked for in, so
/// that a long block costs time in proportion to its length.
const WINDOW: usize = 32;

/// How many values [`Paths::reaches`] looks through before it answers yes,
/// which only ever keeps a pair.
const REACH: usize = 32;

/// The buffers [`partner`] and [`Paths::reaches`] reuse from one call to
/// the next.
#[derive(Default)]
struct Scratch {
    uses: Vec<ValueId>,
    seen: Vec<ValueId>,
    work: Vec<ValueId>,
    /// The paths of the value being paired and of everything it holds
    /// ([`Paths::within`]).
    inside: Vec<Path>,
}

/// The `decref` after `insts[i]` that cancels it, if one does. `value` is
/// what `insts[i]` retains.
fn partner(
    insts: &[Inst],
    gone: &[bool],
    i: usize,
    value: ValueId,
    paths: &Paths,
    scratch: &mut Scratch,
) -> Option<usize> {
    let x = paths.of(value);
    let after = || {
        insts
            .iter()
            .enumerate()
            .skip(i.saturating_add(1))
            .take(WINDOW)
            .filter(|(j, _)| !gone.get(*j).copied().unwrap_or(false))
    };
    // The first `decref` of the same counts is the only candidate, and most
    // `incref`s have none: found first, before anything between is judged.
    let (end, _) = after().find(
        |(_, inst)| matches!(inst, Inst::DecRef { value: v } if *v == value || paths.same(paths.of(*v), x)),
    )?;
    if !paths.within(value, scratch) {
        return None;
    }
    // Whether a use that may give a count away has been seen. Until one has,
    // the value holds the struct's count, so reading it is safe; after one,
    // it may be gone.
    let mut given = false;
    for (_, inst) in after().take_while(|(j, _)| *j != end) {
        crate::profile::work(crate::profile::Work::InstructionsJudgedForPairs, 1);
        // Whether what the instruction does with its operands is judged.
        let judged = match inst {
            // A read takes no count, and what it reads is judged where it is
            // used. Another field of a struct that holds the value is no read
            // of the value at all.
            Inst::GetField { agg, .. } | Inst::GetPayload { agg, .. } => {
                given && !paths.holds(paths.of(*agg), x)
            }
            // Another increment gives nothing away either.
            Inst::GetTag { .. }
            | Inst::ArrayLen { .. }
            | Inst::ArrayGet { .. }
            | Inst::ArraySlice { owned: false, .. }
            | Inst::IncRef { .. } => given,
            _ => true,
        };
        if !judged {
            continue;
        }
        let Scratch {
            uses,
            seen,
            work,
            inside,
        } = &mut *scratch;
        uses.clear();
        inst.operands(uses);
        let mut overlapping = uses
            .iter()
            .filter(|v| !*paths.plain.get(**v) && paths.reaches(**v, inside, seen, work));
        let first = overlapping.next().is_some();
        // A use after the count may have gone reads a freed block, and an
        // instruction that may take the count while it reads the value
        // through a second operand would find it unshared, and write it.
        if first && (given || overlapping.next().is_some()) {
            return None;
        }
        given |= first;
    }
    Some(end)
}

/// The [`Path`] of every value read out of another one, and what each value
/// built from others holds.
struct Paths {
    /// Every value's path.
    paths: PerValue<Path>,
    /// The steps every path is a run of. A path one step longer than the
    /// last one made extends it in place, so a chain of reads shares one run.
    steps: Vec<Step>,
    /// A struct, enum, list or closure's operands, and every value a block
    /// parameter is passed, as `(holder, held)`: by holder, and each holder's
    /// in the order they were found.
    held: Vec<(ValueId, ValueId)>,
    /// Whether a value is a number or a flag, which holds no count: the sum
    /// of a field read out of the value is no use of it.
    plain: PerValue<bool>,
}

/// A read's source, its step, and whether the read keeps the path exact.
type Def = (ValueId, Option<Step>, bool);

impl Paths {
    fn of(&self, v: ValueId) -> Path {
        *self.paths.get(v)
    }

    fn steps(&self, p: Path) -> &[Step] {
        let start = p.start as usize;
        self.steps
            .get(start..start.saturating_add(p.len as usize))
            .unwrap_or(&[])
    }

    /// Whether the two values are the same counts.
    fn same(&self, a: Path, b: Path) -> bool {
        a.exact && b.exact && a.root == b.root && self.steps(a) == self.steps(b)
    }

    /// Whether the value at `a` is a struct or payload the value at `x` is a
    /// field of, at any depth.
    fn holds(&self, a: Path, x: Path) -> bool {
        a.len < x.len && self.overlaps(a, x)
    }

    /// Whether one value holds the other, or they are the same.
    fn overlaps(&self, a: Path, b: Path) -> bool {
        a.root == b.root && self.steps(a).iter().zip(self.steps(b)).all(|(s, t)| s == t)
    }

    /// What value `v` holds.
    fn held(&self, v: ValueId) -> &[(ValueId, ValueId)] {
        let from = self.held.partition_point(|(h, _)| *h < v);
        let to = self.held.partition_point(|(h, _)| *h <= v);
        self.held.get(from..to).unwrap_or(&[])
    }

    /// Fills `scratch.inside` with the path of `x` and of every value `x`
    /// holds, or answers `false` past [`REACH`] values, which keeps the pair.
    ///
    /// A block parameter's path is only itself, but it holds what its jumps
    /// pass it. Without this, `decref list` between `incref opt` and
    /// `decref opt` looked unrelated to an `opt` wrapping one of the list's
    /// elements, and the list freed the element `opt` still named.
    fn within(&self, x: ValueId, scratch: &mut Scratch) -> bool {
        let Scratch {
            seen, work, inside, ..
        } = scratch;
        seen.clear();
        work.clear();
        inside.clear();
        work.push(x);
        while let Some(v) = work.pop() {
            if inside.len() >= REACH {
                return false;
            }
            let path = self.of(v);
            inside.push(path);
            // Only a value that is its own root was built here. One read out
            // of another is already named by its path, and the rest of what
            // its root holds is its siblings.
            if path.len == 0 && !seen.contains(&v) {
                seen.push(v);
                work.extend(self.held(v).iter().map(|(_, v)| *v));
            }
        }
        true
    }

    /// Whether reading `v` may read a value at one of the paths `xs`, or
    /// something in it. Past [`REACH`] values it answers yes.
    fn reaches(
        &self,
        v: ValueId,
        xs: &[Path],
        seen: &mut Vec<ValueId>,
        work: &mut Vec<ValueId>,
    ) -> bool {
        seen.clear();
        work.clear();
        work.push(v);
        let mut looked: usize = 0;
        while let Some(v) = work.pop() {
            looked = looked.saturating_add(1);
            if looked > REACH {
                return true;
            }
            let path = self.of(v);
            if xs.iter().any(|x| self.overlaps(path, *x)) {
                return true;
            }
            if !seen.contains(&path.root) {
                seen.push(path.root);
                work.extend(self.held(path.root).iter().map(|(_, v)| *v));
            }
        }
        false
    }

    fn new(code: &Code, lent: &dyn Fn(FuncIdx) -> Option<usize>) -> Paths {
        let mut held: Vec<(ValueId, ValueId)> = Vec::new();
        let mut defs: PerValue<Option<Def>> = code.per_value(None);
        for block in code.blocks() {
            for inst in &block.insts {
                let (dest, def) = match inst {
                    Inst::GetField {
                        dest, agg, field, ..
                    } => (*dest, (*agg, Some(Step::Field(field.index())), true)),
                    Inst::GetPayload {
                        dest,
                        agg,
                        variant,
                        field,
                        ..
                    } => (
                        *dest,
                        (
                            *agg,
                            Some(Step::Payload(variant.index(), field.index())),
                            true,
                        ),
                    ),
                    Inst::ArrayGet { dest, array, .. } => {
                        (*dest, (*array, Some(Step::Elem), false))
                    }
                    Inst::ArraySlice { dest, array, .. } => (*dest, (*array, None, false)),
                    // A call that lends its answer answers words of an
                    // argument (`rc::infer_lent`), so releasing the argument
                    // is a use of the answer.
                    Inst::Call { dest, func, args } => {
                        match lent(*func).and_then(|at| args.get(at)) {
                            Some(from) => (*dest, (*from, None, false)),
                            None => continue,
                        }
                    }
                    Inst::MakeStruct { dest, fields, .. } | Inst::MakeEnum { dest, fields, .. } => {
                        held.extend(fields.iter().map(|f| (*dest, *f)));
                        continue;
                    }
                    Inst::MakeArray { dest, elems, .. } => {
                        held.extend(elems.iter().map(|e| (*dest, *e)));
                        continue;
                    }
                    Inst::MakeClosure {
                        dest,
                        env: Some(env),
                        ..
                    } => {
                        held.push((*dest, env.value));
                        continue;
                    }
                    _ => continue,
                };
                *defs.get_mut(dest) = Some(def);
            }
            for target in block.term.targets() {
                let params = &code.get(target.block).params;
                for (param, arg) in params.iter().zip(&target.args) {
                    held.push((*param, *arg));
                }
            }
        }
        // A stable sort keeps each holder's values in the order they were found.
        held.sort_by_key(|(h, _)| *h);

        let mut plain = code.per_value(false);
        for v in code.value_ids() {
            *plain.get_mut(v) = !matches!(code.ty_of(v), Type::Agg(_) | Type::Ptr);
        }
        let mut paths = Paths {
            paths: code.per_value_from(&mut PerValue::default(), Path::root),
            steps: Vec::new(),
            held,
            plain,
        };
        // Each read's path, its source's first: a chain is walked up to the
        // first value already on one, then resolved back down. An id defined
        // by a read of itself is no SSA, and ends its own walk that way rather
        // than being walked for ever.
        let mut walked = code.per_value(false);
        let mut chain: Vec<(ValueId, Def)> = Vec::new();
        for v in code.value_ids() {
            let mut at = v;
            while let Some(def) = *defs.get(at) {
                let w = walked.get_mut(at);
                if *w {
                    break;
                }
                *w = true;
                chain.push((at, def));
                at = def.0;
            }
            while let Some((v, (from, step, exact))) = chain.pop() {
                let mut path = paths.of(from);
                path.exact &= exact;
                if let Some(step) = step {
                    let end = path.start.saturating_add(path.len) as usize;
                    if end != paths.steps.len() {
                        let start = path.start as usize;
                        let len = paths.steps.len();
                        paths
                            .steps
                            .extend_from_within(start..start.saturating_add(path.len as usize));
                        path.start = len as u32;
                    }
                    paths.steps.push(step);
                    path.len = path.len.saturating_add(1);
                }
                *paths.paths.get_mut(v) = path;
            }
        }
        paths
    }
}
