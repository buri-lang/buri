//! Match arms into a decision tree.
//!
//! `generate::arm_chain` tested arms in order, which is O(arms) comparisons to
//! reach the last one, and offered a release-mode shortcut that only helped the
//! final arm. A decision tree over the scrutinee's discriminants is O(1) for an
//! enum match and is the shape a `switch` wants in JavaScript, a jump table
//! wants in a machine backend, and a `switch` wants in LLVM. One pass, three
//! beneficiaries — which is the whole argument for it being here rather than in
//! an emitter.
//!
//! A linear arm chain is not a JavaScript decision. It was in the JavaScript
//! file because there was only one file to put it in.
//!
//! The background is Maranget's *Compiling Pattern Matching to Good Decision
//! Trees* and Jacobs' *How to compile pattern matching*, both in `reference/`.
//!
//! # The tree is the `Match`, restructured
//!
//! There is no new node for a decision tree, and that is deliberate. The tree
//! *is* a `Match` whose arms have been rearranged until the emitter's job is
//! mechanical:
//!
//!  * every arm tests one constructor, and no two arms test the same one, so
//!    the arms are mutually exclusive and the order they are emitted in cannot
//!    change which one runs;
//!  * an arm's own pattern binds and never tests below the head — anything an
//!    arm still had to look at moved into a `Match` on that field, so a shared
//!    test is asked once instead of once per arm;
//!  * at most one arm is irrefutable, and it is last, so it is the default.
//!
//! What a backend does with that is a backend's business — a `switch` where
//! the representation has a discriminant to switch on, a chain where it does
//! not (JavaScript's `Option` is a value or `undefined`, which is a test rather
//! than a table). The *decision* is taken once, here; the spelling is not a
//! decision.
//!
//! # Preserving first-match-wins
//!
//! Grouping arms by constructor reorders the tests, and a match with guards can
//! notice: a guarded arm that fails falls through to *later* arms, so a group
//! that moved past one would run the wrong body. Two rules make the rewrite
//! sound, and the pass gives up rather than bending either:
//!
//!  1. **Rows keep their order within a group.** All the arms whose head is
//!     `C` become one arm testing `C` whose body matches on `C`'s field, with
//!     those arms in their original order. A value whose head is `C` can only
//!     ever match an arm whose head is `C` or one that matches anything, so
//!     skipping the arms in between changes nothing — including when one of
//!     them is guarded, since a guard on an arm the value cannot match is not
//!     reached either way.
//!  2. **Every group must be total.** If the last row of a group can fail — a
//!     guard, or a field pattern that still tests something — then a value with
//!     that head could need to fall through to the match's default arm, and
//!     with the arms grouped there is no path from inside a group back out to
//!     it. Rather than duplicate the default into every group, whose cost is
//!     the exponential blow-up that makes naive pattern compilation famous,
//!     the whole match stays a chain.
//!
//! Anything else the pass does not understand — an or-pattern head, a tuple or
//! array or struct head, a binding with a sub-pattern, an irrefutable arm that
//! is not last — leaves the match exactly as it was. The published
//! measurements this comes from put a decision tree at 1.75× and name the
//! correctness risk as the reason not to land one casually;
//! being conservative in the shapes above is what makes it landable at all.

use crate::compiler::middle::monomorphize::{Func, FuncKind, Program};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{self, Arm, Expr, ExprKind, FieldPat, PatKind, Pattern};
use crate::compiler::semantics::types::{FieldId, FuncIdx, Ty, TyConId, VariantId};
use crate::hash::Map;
use buri_kernel::decision::{self as kernel_decision, DecisionHead};

/// Rewrites every `Match` whose arms discriminate on a scrutinee into a tree
/// of discriminant tests.
///
/// `decides` is `dce::run`'s answer: which bodies hold a match of two or more
/// arms, the only kind [`group`] rewrites. A function past its end was
/// appended since, by `tail_calls`, and is walked.
pub fn run(program: &mut Program, decides: &Dense<FuncIdx, bool>) {
    for (i, f) in program.funcs.entries_mut() {
        let Func { locals, kind, .. } = f;
        let FuncKind::Body(body) = kind else { continue };
        if i.index() < decides.len() && !*decides.get(i) {
            continue;
        }
        crate::profile::work(crate::profile::Work::BodiesWalkedForDecisions, 1);
        rewrite(locals, body);
    }
}

/// Depth first, so an arm's body is already a tree by the time the match
/// holding it becomes one — and so the nested matches this pass *creates* are
/// visited by the explicit call in [`collapse`] rather than being missed.
///
/// Nothing here clones an arm that it keeps: a match is decided from borrowed
/// patterns first, and its arms are moved into the tree only once every group
/// is known to succeed. Cloning every node's type and every kept arm was most
/// of this pass's time, on a pass whose output is the size of its input.
fn rewrite(locals: &mut typed::Locals, e: &mut Expr) {
    typed::children_mut(e, &mut |child| rewrite(locals, child));
    let Expr { kind, ty, .. } = e;
    if let ExprKind::Match { arms, .. } = kind {
        group(locals, arms, ty);
    }
}

/// What an arm's pattern tests before it looks at anything below it.
///
/// Two arms with equal heads are two arms one value can reach, in the order
/// they were written; two arms with different constructor heads are two arms no
/// value can both reach.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Head<'a> {
    /// A variant of an enum, by its index and the type it belongs to.
    Tag(TyConId, VariantId),
    Int(u128, bool),
    Str(&'a str),
    Char(char),
    Bool(bool),
    /// Matches whatever it is given: a wildcard, or a plain binding.
    Any,
}

/// The head of a pattern, or `None` for a shape this pass does not rewrite.
fn head(p: &Pattern) -> Option<Head<'_>> {
    match &p.kind {
        PatKind::Wild | PatKind::Unit => Some(Head::Any),
        // A binding *with* a sub-pattern tests through the binding, and
        // grouping it would have to carry the outer name into the group's own
        // arm. Rare enough to be worth a chain rather than a special case.
        PatKind::Bind { sub: None, .. } => Some(Head::Any),
        PatKind::Variant { con, variant, .. } => Some(Head::Tag(*con, *variant)),
        PatKind::Number {
            value: typed::NumberLit::Int(v, neg),
            ..
        } => Some(Head::Int(v.get(), *neg)),
        PatKind::Str(s) => Some(Head::Str(s)),
        PatKind::Char(c) => Some(Head::Char(*c)),
        PatKind::Bool(b) => Some(Head::Bool(*b)),
        _ => None,
    }
}

/// Whether this pattern matches every value of its type, decided without the
/// type tables the middle end's shared half does not carry.
///
/// Conservative in the one direction that is safe: a single-variant enum's
/// pattern is called refutable here, which costs a match its rewrite and
/// cannot cost it its meaning.
fn always_matches(p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Wild | PatKind::Unit | PatKind::Error => true,
        PatKind::Bind { sub, .. } => sub.as_ref().is_none_or(|s| always_matches(s)),
        PatKind::Tuple(ps) => ps.iter().all(always_matches),
        PatKind::Struct { fields, .. } => fields.iter().all(|f| always_matches(&f.pattern)),
        _ => false,
    }
}

/// What becomes of one group of arms.
enum Fate {
    /// One arm, total: it is already the group, and moves as it is.
    Keep,
    /// Several arms testing one variant, collapsed on one of its fields.
    Collapse(Collapse),
    /// A group the rewrite cannot build, so the whole match stays a chain.
    Decline,
}

/// The variant several arms test, and the field [`column`] chose to collapse
/// them on.
#[derive(Clone, Copy)]
struct Collapse {
    con: TyConId,
    variant: VariantId,
    column: FieldId,
}

/// The arms of one match, grouped by head — or left as they are where
/// grouping would have to guess.
fn group(locals: &mut typed::Locals, arms: &mut Vec<Arm>, ty: &Ty) {
    if arms.len() < 2 {
        return;
    }
    let Some(heads) = arms
        .iter()
        .map(|a| head(&a.pattern))
        .collect::<Option<Vec<Head>>>()
    else {
        return;
    };

    // Check structural head validity via the verified kernel (`validate_heads`).
    let validate_input: Vec<DecisionHead> = heads
        .iter()
        .map(|h| match h {
            Head::Any => DecisionHead::Any,
            _ => DecisionHead::Tag(0),
        })
        .collect();
    let Some(default) = kernel_decision::validate_heads(&validate_input) else {
        return;
    };
    // A last arm that matches anything has no guard: the checker refuses a
    // match that one would leave short, and an arm after a total set as
    // unreachable.

    // First-appearance order, so the emitted tests are in the order they were
    // written wherever the writer's order was already a partition — which
    // keeps the diff of this pass readable and the output stable.
    //
    // One pass, with the group each head names looked up rather than scanned
    // for. A scan per head is quadratic in the arm count, and a match is as
    // wide as its enum: `wide-match/20k` is one 10,000-arm match, and this was
    // 100 M head comparisons in a pass whose output is linear.
    let count = heads.len();
    // A default is one of the heads, so this cannot go below zero.
    let tested = count.saturating_sub(usize::from(default));
    let mut group_of: Map<&Head, usize> = Map::default();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, h) in heads.iter().enumerate().take(tested) {
        let slot = *group_of.entry(h).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len().saturating_sub(1)
        });
        #[expect(
            clippy::indexing_slicing,
            reason = "`slot` was handed out as an index into `groups`"
        )]
        groups[slot].push(i);
    }
    // Nothing to hoist: one test is one test however it is emitted.
    if groups.len() < 2 {
        return;
    }

    let fates: Vec<Fate> = groups
        .iter()
        .map(|rows| match rows.as_slice() {
            // One arm tests this constructor, so it is already the group.
            // Whether it can fail still matters: a value that reaches it and
            // fails has nowhere left to go.
            [only] if arms.get(*only).is_some_and(total) => Fate::Keep,
            [] | [_] => Fate::Decline,
            many => {
                let rows: Vec<&Arm> = many.iter().filter_map(|i| arms.get(*i)).collect();
                column(&rows).map_or(Fate::Decline, Fate::Collapse)
            }
        })
        .collect();

    if let Some(declined) = fates.iter().position(|f| matches!(f, Fate::Decline)) {
        // The groups ahead of the one that declined are built anyway, from
        // copies, and thrown away: each takes fresh locals, and a local's
        // index is its name, so taking them is what keeps every later one
        // where it was.
        for (rows, fate) in groups.iter().zip(&fates).take(declined) {
            if let Fate::Collapse(c) = fate {
                let rows: Vec<Arm> = rows.iter().filter_map(|i| arms.get(*i)).cloned().collect();
                drop(collapse(locals, rows, *c, ty));
            }
        }
        return;
    }

    // Verify the computed grouping against the formally verified kernel before
    // applying the rewrite (debug tripwire, matching `ir::verify`).
    #[cfg(debug_assertions)]
    {
        let mut tag_ids: Map<(TyConId, VariantId), u32> = Map::default();
        let mut opaque_ids: Map<&str, u32> = Map::default();
        let kernel_heads: Vec<DecisionHead> = heads
            .iter()
            .map(|h| match h {
                Head::Tag(con, variant) => {
                    let next = tag_ids.len() as u32;
                    let id = *tag_ids.entry((*con, *variant)).or_insert(next);
                    DecisionHead::Tag(id)
                }
                Head::Int(v, neg) => DecisionHead::Int(*v as u64, (*v >> 64) as u64, *neg),
                Head::Str(s) => {
                    let next = opaque_ids.len() as u32;
                    let id = *opaque_ids.entry(s).or_insert(next);
                    DecisionHead::Opaque(id)
                }
                Head::Char(c) => DecisionHead::Char(*c as u32),
                Head::Bool(b) => DecisionHead::Boolean(*b),
                Head::Any => DecisionHead::Any,
            })
            .collect();
        let totals: Vec<bool> = arms.iter().map(total).collect();
        let kernel_groups: Vec<kernel_decision::DecisionGroup> = groups
            .iter()
            .filter_map(|rows| {
                let first_row = *rows.first()?;
                Some(kernel_decision::DecisionGroup {
                    head: *kernel_heads.get(first_row)?,
                    rows: rows.clone(),
                })
            })
            .collect();
        crate::diagnostics::invariant_with(
            kernel_decision::verify_group_plan(&kernel_heads, &totals, &kernel_groups, default),
            || "decision::group produced a grouping rejected by buri_kernel::decision".into(),
        );
    }

    let mut owned: Vec<Option<Arm>> = std::mem::take(arms).into_iter().map(Some).collect();
    let mut take = |i: usize| owned.get_mut(i).and_then(Option::take);
    let mut out: Vec<Arm> = Vec::with_capacity(groups.len().saturating_add(usize::from(default)));
    for (rows, fate) in groups.iter().zip(&fates) {
        match fate {
            Fate::Keep => out.extend(rows.first().and_then(|i| take(*i))),
            Fate::Collapse(c) => {
                let rows: Vec<Arm> = rows.iter().filter_map(|i| take(*i)).collect();
                out.extend(collapse(locals, rows, *c, ty));
            }
            Fate::Decline => {}
        }
    }
    if default {
        out.extend(take(count.saturating_sub(1)));
    }
    *arms = out;
}

/// Whether an arm, having matched its head, cannot then fail.
fn total(a: &Arm) -> bool {
    a.guard.is_none()
        && fields_of(&a.pattern)
            .iter()
            .all(|f| always_matches(&f.pattern))
}

fn fields_of(p: &Pattern) -> &[FieldPat] {
    match &p.kind {
        PatKind::Variant { fields, .. } => fields,
        _ => &[],
    }
}

/// The variant several arms test and the field they can be collapsed on, or
/// `None` where they cannot be.
///
/// One column. Two arms disagreeing about two fields of one constructor would
/// need a scrutinee that is both, and building a tuple to be one is an
/// allocation this pass would be adding rather than removing.
fn column(rows: &[&Arm]) -> Option<Collapse> {
    let first = rows.first()?;
    let PatKind::Variant { con, variant, .. } = first.pattern.kind else {
        return None;
    };
    let mut tested: Option<FieldId> = None;
    for row in rows {
        for f in fields_of(&row.pattern) {
            if always_matches(&f.pattern) {
                continue;
            }
            match tested {
                Some(c) if c == f.index => {}
                Some(_) => return None,
                None => tested = Some(f.index),
            }
        }
    }
    let column = match tested {
        Some(c) => c,
        // Nothing below the head is tested, so these arms differ by guard
        // alone; any field will do as the thing to write the inner match over,
        // and one a row binds a name in is the one that lets the rewrite keep
        // that name.
        None => rows
            .iter()
            .flat_map(|row| fields_of(&row.pattern))
            .find(|f| binds_any(&f.pattern))
            .or_else(|| fields_of(&first.pattern).first())
            .map(|f| f.index)?,
    };
    // Validate the chosen column via the verified kernel.
    let mut refutable_cols = Vec::new();
    let mut binding_cols = Vec::new();
    for row in rows {
        for f in fields_of(&row.pattern) {
            (!always_matches(&f.pattern)).then(|| refutable_cols.push(f.index.index()));
            binds_any(&f.pattern).then(|| binding_cols.push(f.index.index()));
        }
    }
    kernel_decision::check_collapse_column(column.index(), &refutable_cols, &binding_cols)
        .then_some(())?;
    // The last row is what a value with this head falls back on, and it has to
    // catch everything: there is no way out of a group.
    if !total(rows.last()?) {
        return None;
    }
    Some(Collapse {
        con,
        variant,
        column,
    })
}

fn binds_any(p: &Pattern) -> bool {
    let mut any = false;
    p.each_bind(&mut |_| any = true);
    any
}

/// Several arms testing one constructor, collapsed into one arm that tests it
/// and one `Match` on the field [`column`] chose.
///
/// The field is bound to a fresh local rather than re-projected per arm, which
/// is what "shared tests hoisted" means here: the head is tested once, the
/// projection happens once, and what is left is a smaller match the same rules
/// apply to.
fn collapse(locals: &mut typed::Locals, rows: Vec<Arm>, at: Collapse, ty: &Ty) -> Option<Arm> {
    let Collapse {
        con,
        variant,
        column,
    } = at;
    let first = rows.first()?;
    let (head_ty, head_span, arm_span) = (first.pattern.ty, first.pattern.span, first.span);

    // Determine the column's field type from the first row that actually names
    // `column`. Previously, `sub` synthesized omitted-column wildcards with
    // `head_ty` (the outer enum type) and read `arms.first()?.pattern.ty`,
    // mistyping both omitted wildcards and `held` whenever a record variant
    // omitted `column` via `..`.
    let (bound_ty, bound_span) = rows.iter().find_map(|row| {
        fields_of(&row.pattern)
            .iter()
            .find(|f| f.index == column)
            .map(|f| (f.pattern.ty, f.pattern.span))
    })?;

    // Each row's pattern on the column, moved out of it. A row that does not
    // name the column matches anything there at `bound_ty`.
    let sub = |row: &mut Arm| -> Pattern {
        let span = row.pattern.span;
        let found = match &mut row.pattern.kind {
            PatKind::Variant { fields, .. } => fields.iter_mut().find(|f| f.index == column),
            _ => None,
        };
        match found {
            Some(f) => std::mem::replace(
                &mut f.pattern,
                Pattern {
                    kind: PatKind::Wild,
                    ty: Ty::UNIT,
                    span,
                },
            ),
            None => Pattern {
                kind: PatKind::Wild,
                ty: bound_ty,
                span,
            },
        }
    };
    let mut arms: Vec<Arm> = Vec::with_capacity(rows.len());
    for mut row in rows {
        let pattern = sub(&mut row);
        arms.push(Arm {
            pattern,
            guard: row.guard,
            body: row.body,
            span: row.span,
        });
    }
    let held = locals.push(typed::Local {
        name: Name::new("col"),
        ty: bound_ty,
        span: bound_span,
    });

    let mut body = Expr::new(
        ExprKind::Match {
            scrutinee: Box::new(Expr::new(ExprKind::Local(held), bound_ty, bound_span)),
            arms,
        },
        *ty,
        arm_span,
    );
    // The match just built is a match like any other, and the column below it
    // may be a tree too.
    rewrite(locals, &mut body);

    Some(Arm {
        pattern: Pattern {
            kind: PatKind::Variant {
                con,
                variant,
                fields: vec![FieldPat {
                    index: column,
                    pattern: Pattern {
                        kind: PatKind::Bind {
                            local: held,
                            sub: None,
                        },
                        ty: bound_ty,
                        span: bound_span,
                    },
                }],
            },
            ty: head_ty,
            span: head_span,
        },
        guard: None,
        body,
        span: arm_span,
    })
}

#[cfg(test)]
mod tests {
    use super::{run, Dense};
    use crate::compiler::middle::func_id;
    use crate::compiler::middle::local_id;
    use crate::compiler::middle::monomorphize::{Func, FuncKind, Program, ProgramRoots, Root};
    use crate::compiler::semantics::name::Name;
    use crate::compiler::semantics::typed::{
        Arm, Expr, ExprKind, FieldPat, Local, Magnitude, NumberLit, PatKind, Pattern,
    };
    use crate::compiler::semantics::types::{FieldId, Prim, Ty, VariantId};
    use crate::diagnostics::Span;
    use crate::hash::Map as HashMap;

    fn e(kind: ExprKind) -> Expr {
        Expr::new(kind, Ty::UNIT, Span::default())
    }

    /// The literal pattern `n`, as `monomorphize` leaves it at `I64`.
    fn int(n: u128) -> PatKind {
        PatKind::Number {
            prim: Prim::I64,
            value: NumberLit::Int(Magnitude::new(n), false),
        }
    }

    fn pat(kind: PatKind) -> Pattern {
        Pattern {
            kind,
            ty: Ty::UNIT,
            span: Span::default(),
        }
    }

    /// `.V(sub)`, the one-field variant every case here is written over.
    fn variant(v: VariantId, sub: PatKind) -> Pattern {
        pat(PatKind::Variant {
            con: Prim::U16.con(),
            variant: v,
            fields: vec![FieldPat {
                index: FieldId::FIRST,
                pattern: pat(sub),
            }],
        })
    }

    fn arm(pattern: Pattern, guard: Option<Expr>, body: u128) -> Arm {
        Arm {
            pattern,
            guard,
            body: e(ExprKind::Int(Magnitude::new(body), false)),
            span: Span::default(),
        }
    }

    /// One function whose whole body is the match under test.
    fn matched(arms: Vec<Arm>) -> Program {
        let body = e(ExprKind::Match {
            scrutinee: Box::new(e(ExprKind::Local(local_id(0)))),
            arms,
        });
        Program {
            sites: Default::default(),
            funcs: [Func {
                symbol: "f".to_string(),
                debug_name: "f".to_string(),
                params: vec![local_id(0)],
                locals: [Local {
                    name: Name::new("s"),
                    ty: Ty::UNIT,
                    span: Span::default(),
                }]
                .into_iter()
                .collect(),
                kind: FuncKind::Body(body),
                ret: Ty::UNIT,
                desc: None,
                env: false,
                span: Span::default(),
            }]
            .into_iter()
            .collect(),
            roots: ProgramRoots::Main(Root::assumed(func_id(0))),
            descriptors: Vec::new(),
            desc_modules: Vec::new(),
            desc_index: HashMap::default(),
            cell_equal: HashMap::default(),
            shapes: Default::default(),
            stylesheet: String::new(),
            inline_styles: false,
            inline_animations: false,
            icons: false,
            tooltips: false,
            drawings: false,
            themes: false,
            chunks: Vec::new(),
            hosted: Default::default(),
            instances: Default::default(),
            engine: Vec::new(),
            runtime_seeks: Vec::new(),
            verified: Default::default(),
        }
    }

    fn arms_of(p: &Program) -> &[Arm] {
        match &p.funcs.as_slice()[0].body().unwrap().kind {
            ExprKind::Match { arms, .. } => arms,
            _ => panic!("the body is the match"),
        }
    }

    /// A match that already tests each constructor once is already a tree.
    #[test]
    fn a_partition_is_left_as_it_was() {
        let mut p = matched(vec![
            arm(variant(VariantId::SOME, PatKind::Wild), None, 1),
            arm(variant(VariantId::NONE, PatKind::Wild), None, 2),
        ]);
        run(&mut p, &Dense::default());
        assert_eq!(arms_of(&p).len(), 2);
        assert!(matches!(
            arms_of(&p)[0].pattern.kind,
            PatKind::Variant {
                variant: VariantId::SOME,
                ..
            }
        ));
    }

    /// Two arms on one constructor become one test of it and a match on the
    /// field they disagree about — the shared test asked once.
    #[test]
    fn arms_on_one_constructor_are_hoisted_into_one_test() {
        let mut p = matched(vec![
            arm(variant(VariantId::SOME, int(1)), None, 10),
            arm(variant(VariantId::SOME, PatKind::Wild), None, 20),
            arm(variant(VariantId::NONE, PatKind::Wild), None, 30),
        ]);
        run(&mut p, &Dense::default());
        let arms = arms_of(&p);
        assert_eq!(arms.len(), 2);
        // The group's own arm binds the column rather than testing it.
        let PatKind::Variant {
            variant: VariantId::SOME,
            fields,
            ..
        } = &arms[0].pattern.kind
        else {
            panic!("the group tests its constructor")
        };
        assert!(matches!(
            fields[0].pattern.kind,
            PatKind::Bind { sub: None, .. }
        ));
        // And the two rows are inside, in the order they were written.
        let ExprKind::Match { arms: inner, .. } = &arms[0].body.kind else {
            panic!("the column is a match")
        };
        assert_eq!(inner.len(), 2);
        assert!(matches!(
            inner[0].pattern.kind,
            PatKind::Number {
                value: NumberLit::Int(m, false),
                ..
            } if m.get() == 1
        ));
        assert!(matches!(inner[0].body.kind, ExprKind::Int(m, false) if m.get() == 10));
        assert!(matches!(inner[1].body.kind, ExprKind::Int(m, false) if m.get() == 20));
        // A fresh local holds the column.
        assert_eq!(p.funcs.as_slice()[0].locals.len(), 2);
    }

    /// A guarded arm may fail into a later arm, and grouping must keep it able
    /// to: the guard travels into the group, ahead of the row that catches it.
    #[test]
    fn a_guarded_arm_keeps_the_arm_it_falls_through_to() {
        let mut p = matched(vec![
            arm(
                variant(VariantId::SOME, PatKind::Wild),
                Some(e(ExprKind::Bool(true))),
                10,
            ),
            arm(variant(VariantId::NONE, PatKind::Wild), None, 20),
            arm(variant(VariantId::SOME, PatKind::Wild), None, 30),
        ]);
        run(&mut p, &Dense::default());
        let arms = arms_of(&p);
        assert_eq!(arms.len(), 2);
        assert!(
            arms[0].guard.is_none(),
            "the group's own test is not guarded"
        );
        let ExprKind::Match { arms: inner, .. } = &arms[0].body.kind else {
            panic!("the column is a match")
        };
        assert!(inner[0].guard.is_some());
        assert!(matches!(inner[1].body.kind, ExprKind::Int(m, false) if m.get() == 30));
    }

    /// A group whose last row can still fail would have to fall out of the
    /// group and into the default, and there is no path back out — so the
    /// match stays a chain rather than duplicating the default into it.
    #[test]
    fn a_group_that_can_fail_is_declined() {
        let mut p = matched(vec![
            arm(variant(VariantId::SOME, int(1)), None, 10),
            arm(variant(VariantId::NONE, PatKind::Wild), None, 20),
            arm(pat(PatKind::Wild), None, 30),
        ]);
        run(&mut p, &Dense::default());
        assert_eq!(arms_of(&p).len(), 3);
        assert!(matches!(
            arms_of(&p)[0].pattern.kind,
            PatKind::Variant { .. }
        ));
    }

    /// An arm that matches anything hides every arm after it, and this pass
    /// does not reason about that: it declines.
    #[test]
    fn an_irrefutable_arm_that_is_not_last_is_declined() {
        let mut p = matched(vec![
            arm(variant(VariantId::SOME, PatKind::Wild), None, 10),
            arm(pat(PatKind::Wild), None, 20),
            arm(variant(VariantId::NONE, PatKind::Wild), None, 30),
        ]);
        run(&mut p, &Dense::default());
        assert_eq!(arms_of(&p).len(), 3);
        assert!(matches!(arms_of(&p)[1].pattern.kind, PatKind::Wild));
    }

    /// An or-pattern head reaches several constructors from one body, which is
    /// a row this pass would have to duplicate to group.
    #[test]
    fn an_or_pattern_head_is_declined() {
        let mut p = matched(vec![
            arm(
                pat(PatKind::Or(vec![
                    variant(VariantId::SOME, PatKind::Wild),
                    variant(VariantId::NONE, PatKind::Wild),
                ])),
                None,
                10,
            ),
            arm(variant(VariantId::GREATER, PatKind::Wild), None, 20),
        ]);
        run(&mut p, &Dense::default());
        assert!(matches!(arms_of(&p)[0].pattern.kind, PatKind::Or(_)));
    }

    /// Literal arms group too, and a trailing wildcard stays the default.
    #[test]
    fn literal_arms_keep_their_default() {
        let mut p = matched(vec![
            arm(pat(int(0)), None, 10),
            arm(pat(int(1)), None, 20),
            arm(pat(PatKind::Wild), None, 30),
        ]);
        run(&mut p, &Dense::default());
        let arms = arms_of(&p);
        assert_eq!(arms.len(), 3);
        assert!(matches!(arms[2].pattern.kind, PatKind::Wild));
    }

    /// When a record-variant arm omits the collapsed field column and a later
    /// arm in the same group tests that field with a distinct type (`Bool` vs
    /// `I64`), `collapse` must type the hoisted field binding as the field's
    /// own type (`Bool`), not the variant head's type (`I64`).
    #[test]
    fn collapsing_a_record_variant_with_omitted_field_keeps_the_field_type() {
        let bool_ty = Ty::con(Prim::Bool.con(), []);
        let i64_ty = Ty::con(Prim::I64.con(), []);
        let first_omits_field = Pattern {
            kind: PatKind::Variant {
                con: Prim::U16.con(),
                variant: VariantId::SOME,
                fields: vec![],
            },
            ty: i64_ty,
            span: Span::default(),
        };
        let second_tests_field = Pattern {
            kind: PatKind::Variant {
                con: Prim::U16.con(),
                variant: VariantId::SOME,
                fields: vec![FieldPat {
                    index: FieldId::declared(1),
                    pattern: Pattern {
                        kind: PatKind::Bool(true),
                        ty: bool_ty,
                        span: Span::default(),
                    },
                }],
            },
            ty: i64_ty,
            span: Span::default(),
        };
        let third_omits_field = Pattern {
            kind: PatKind::Variant {
                con: Prim::U16.con(),
                variant: VariantId::SOME,
                fields: vec![],
            },
            ty: i64_ty,
            span: Span::default(),
        };
        let mut p = matched(vec![
            arm(
                first_omits_field,
                Some(Expr::new(ExprKind::Bool(true), bool_ty, Span::default())),
                10,
            ),
            arm(second_tests_field, None, 20),
            arm(third_omits_field, None, 30),
            arm(variant(VariantId::NONE, PatKind::Wild), None, 40),
        ]);
        run(&mut p, &Dense::default());
        let arms = arms_of(&p);
        assert_eq!(arms.len(), 2);
        let PatKind::Variant { fields, .. } = &arms[0].pattern.kind else {
            panic!("expected hoisted variant arm");
        };
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].index, FieldId::declared(1));
        assert_eq!(fields[0].pattern.ty, bool_ty);
        let ExprKind::Match {
            scrutinee,
            arms: inner,
            ..
        } = &arms[0].body.kind
        else {
            panic!("expected collapsed inner match");
        };
        assert_eq!(scrutinee.ty, bool_ty);
        assert_eq!(inner[0].pattern.ty, bool_ty);
        assert_eq!(inner[1].pattern.ty, bool_ty);
    }
}
