//! A `let` that names a field path, `let held = acc.items;`, or another name,
//! replaced by the path at every read of the name.
//!
//! Values are immutable and a `LocalId` is bound once, so `held` and
//! `acc.items` are the same value wherever `held` is in scope, and reading a
//! field of a struct or a tuple costs nothing: both are words of the local's
//! own value. What changes is what `middle::rc` can see. A functional update
//! over a dying `acc` moves a replaced field it reads exactly once
//! (`rc::moved_fields`), so `Acc { ..acc, items: acc.items.push(ctx, x) }`
//! pushes in place. Through a name, `held` took a count of its own at the
//! `let`, the update released the old field after it, and the push between
//! the two found the list at two and copied it, once per push.
//!
//! **The native branch only**, after `closures`: a lambda is a lifted function
//! by then, so a name is never read from inside another function's body, and
//! JavaScript stays the reference the agreement tests compare against.
//!
//! First, a block a statement matches on, or reads a field of, gives the
//! `let`s it starts with to the enclosing block ([`hoist`]). The inliner
//! pastes a call as `{ let self = m; let key = k; lookup(self.root, key) }`,
//! and `rc` reads `match (lookup(m.root, key))` as a read out of `m`, where a
//! block is a value it has to own.

use crate::compiler::middle::monomorphize::Program;
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Stmt};
use crate::compiler::semantics::types::LocalId;
use crate::hash::{Map, Set};

pub fn run(program: &mut Program) {
    for f in &mut program.funcs {
        if let Some(body) = f.body_mut() {
            forward_body(body);
        }
    }
}

/// One walk, outside in: a block's own names are forwarded before the blocks
/// inside it are reached, so the `let items = held;` the inliner writes inside
/// becomes `let items = acc.1;` and is forwarded in turn.
fn forward_body(body: &mut Expr) {
    // A name a functional update is written over stays a name. Over a dying
    // local the update takes the local's count and moves the fields it
    // replaces (`rc::update_dying`); over a path there is no local to take,
    // and `{ ..o.inner, items: o.inner.items.push(..) }` copies the list.
    // (`fields.rs`'s
    // `a_list_in_a_record_nested_in_a_record_grows_in_place_through_an_inlined_step`.)
    //
    // Once for the body: a local is bound once and read only in its scope, so
    // the bases of the whole body are, for every block's own names, the bases
    // under that block. Forwarding never makes or unmakes one: it replaces
    // only names that aren't bases.
    //
    // The same walk hoists ([`hoist`]), so a body is walked once before
    // forwarding, not twice.
    let mut bases: Set<LocalId> = Set::default();
    let mut used: Set<LocalId> = Set::default();
    let mut lets = false;
    hoist(body, &mut bases, &mut used, &mut lets);
    // A body binding no path has nothing to forward.
    if !lets {
        return;
    }
    let mut paths: Map<LocalId, Expr> = Map::default();
    forward(body, &bases, &used, &mut paths);
}

/// Replaces every forwarded name under `e` by its path, and forwards the names
/// the blocks under it bind. A path holds no name forwarded after it, so one
/// table answers for every enclosing block at once.
fn forward(
    e: &mut Expr,
    bases: &Set<LocalId>,
    used: &Set<LocalId>,
    paths: &mut Map<LocalId, Expr>,
) {
    visited(1);
    match &mut e.kind {
        ExprKind::Local(l) => {
            if let Some(path) = paths.get(l) {
                let span = e.span;
                *e = path.clone();
                e.span = span;
            }
        }
        ExprKind::Block { stmts, tail } => {
            // In order, so `let b = a.items;` after `let a = acc.inner;` is a
            // path by the time it is reached.
            //
            // An unread binding (`!used.contains(&name)`) has no sites to
            // forward into and may be a `tail_calls` unread-slot disposal
            // (`let x_unread = x;`) that `middle::rc` relies on to emit
            // `DecRef(x)` on a merged loop entry, so keep it intact.
            stmts.retain_mut(|s| {
                let value = match s {
                    Stmt::Let { value, .. } => value,
                    Stmt::Expr(e) => e,
                };
                forward(value, bases, used, paths);
                match path_let(s) {
                    Some((name, path)) if !bases.contains(&name) & used.contains(&name) => {
                        paths.insert(name, path.clone());
                        false
                    }
                    _ => true,
                }
            });
            if let Some(t) = tail {
                forward(t, bases, used, paths);
            }
        }
        _ => typed::children_mut(e, &mut |k| forward(k, bases, used, paths)),
    }
}

/// Moves the leading `let`s out of every block that a statement or a block's
/// tail evaluates first, in front of it: `let got = match ({ let k = i; f(k)
/// })` becomes `let k = i; let got = match (f(k))`. Each `LocalId` is bound
/// once, so no name is captured, and the `let`s still run first.
///
/// On the way, notes the locals a functional update is written over in
/// `bases`, every local read anywhere in `used`, and in `lets` whether any
/// block, once hoisted, binds a path.
fn hoist(e: &mut Expr, bases: &mut Set<LocalId>, used: &mut Set<LocalId>, lets: &mut bool) {
    visited(1);
    match &mut e.kind {
        ExprKind::Local(l) => {
            used.insert(*l);
        }
        ExprKind::StructUpdate { base, .. } => {
            if let ExprKind::Local(l) = base.kind {
                bases.insert(l);
            }
        }
        ExprKind::Block { stmts, tail } => {
            // Rebuilt only where something moves, which few blocks have.
            let moves = stmts
                .iter()
                .map(value)
                .chain(tail.as_deref())
                .any(lifts_under);
            if moves {
                let mut out = Vec::with_capacity(stmts.len());
                for mut s in std::mem::take(stmts) {
                    lift_under(value_mut(&mut s), &mut out);
                    out.push(s);
                }
                if let Some(t) = tail {
                    lift_under(t, &mut out);
                }
                *stmts = out;
            }
            *lets |= stmts.iter().any(|s| path_let(s).is_some());
        }
        _ => {}
    }
    typed::children_mut(e, &mut |k| hoist(k, bases, used, lets));
}

/// Whether [`lift_under`] would change `e`.
fn lifts_under(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Match { scrutinee: x, .. }
        | ExprKind::Field { base: x, .. }
        | ExprKind::TupleIndex { base: x, .. }
        | ExprKind::If { cond: x, .. } => lifts(x),
        _ => false,
    }
}

/// Whether [`lift`] would change `e`.
fn lifts(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block {
            stmts,
            tail: Some(_),
        } => stmts.first().is_none_or(named),
        _ => lifts_under(e),
    }
}

/// Lifts the block `e` evaluates first, unless `e` is that block: a block a
/// `let` binds whole keeps its names, which `elements` reads to find the
/// index of a `getOr`.
fn lift_under(e: &mut Expr, out: &mut Vec<Stmt>) {
    match &mut e.kind {
        ExprKind::Match { scrutinee: x, .. }
        | ExprKind::Field { base: x, .. }
        | ExprKind::TupleIndex { base: x, .. }
        | ExprKind::If { cond: x, .. } => lift(x, out),
        _ => {}
    }
}

/// Moves the leading `let`s that bind a name in the block `e` is to `out`,
/// and when nothing else is left of the block, does the same for the block
/// its tail evaluates first. A block that keeps statements keeps them where
/// they are: `vacate` finds a map's read by the statement that takes the map
/// apart, `let Map { table, slots, .. } = self;`, inside the match's
/// scrutinee.
fn lift(e: &mut Expr, out: &mut Vec<Stmt>) {
    let (ty, span) = (e.ty, e.span);
    let ExprKind::Block {
        stmts,
        tail: Some(t),
    } = &mut e.kind
    else {
        return lift_under(e, out);
    };
    let names = stmts.iter().take_while(|s| named(s)).count();
    out.extend(stmts.drain(..names));
    if stmts.is_empty() {
        let empty = Expr::new(ExprKind::Tuple(Vec::new()), ty, span);
        *e = std::mem::replace(&mut **t, empty);
        lift(e, out);
    }
}

/// `let name = value;`.
fn named(s: &Stmt) -> bool {
    matches!(
        s,
        Stmt::Let {
            pattern: typed::Pattern {
                kind: PatKind::Bind { sub: None, .. },
                ..
            },
            ..
        }
    )
}

fn value(s: &Stmt) -> &Expr {
    match s {
        Stmt::Let { value, .. } => value,
        Stmt::Expr(e) => e,
    }
}

fn value_mut(s: &mut Stmt) -> &mut Expr {
    match s {
        Stmt::Let { value, .. } => value,
        Stmt::Expr(e) => e,
    }
}

/// Counts `n` nodes this pass visited, `forward nodes visited` in
/// `BURI_PROFILE`.
fn visited(n: usize) {
    crate::profile::work(crate::profile::Work::ForwardNodesVisited, n);
}

/// `let name = path;` with `path` a local or a chain of field and tuple reads
/// off one.
fn path_let(s: &Stmt) -> Option<(LocalId, &Expr)> {
    let Stmt::Let { pattern, value, .. } = s else {
        return None;
    };
    let PatKind::Bind { local, sub: None } = &pattern.kind else {
        return None;
    };
    is_path(value).then_some((*local, value))
}

fn is_path(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) => true,
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => is_path(base),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::forward_body;
    use crate::compiler::middle::local_id;
    use crate::compiler::semantics::typed::{Expr, ExprKind, PatKind, Pattern, Stmt};
    use crate::compiler::semantics::types::{FieldId, Prim, Ty};
    use crate::diagnostics::Span;

    fn e(kind: ExprKind) -> Expr {
        Expr::new(kind, Ty::ERROR, Span::default())
    }

    fn local(i: u32) -> Expr {
        e(ExprKind::Local(local_id(i)))
    }

    fn field(base: Expr, index: usize) -> Expr {
        e(ExprKind::Field {
            base: Box::new(base),
            index: FieldId::declared(index),
        })
    }

    fn let_(i: u32, value: Expr) -> Stmt {
        let pattern = Pattern {
            kind: PatKind::Bind {
                local: local_id(i),
                sub: None,
            },
            ty: Ty::ERROR,
            span: Span::default(),
        };
        Stmt::Let {
            pattern,
            value,
            span: Span::default(),
        }
    }

    fn block(stmts: Vec<Stmt>, tail: Expr) -> Expr {
        e(ExprKind::Block {
            stmts,
            tail: Some(Box::new(tail)),
        })
    }

    fn update(base: Expr, value: Expr) -> Expr {
        e(ExprKind::StructUpdate {
            con: Prim::Bool.con(),
            base: Box::new(base),
            updates: vec![(FieldId::FIRST, value)],
        })
    }

    /// Paths reach every later read, through nested blocks and chained `let`s;
    /// a name an update is written over stays a name, wherever the update is.
    #[test]
    fn paths_reach_nested_blocks_and_update_bases_stay_names() {
        // p = 0, q = 1, a = 2, u = 3, r = 4, b = 5, c = 6
        let mut body = block(
            vec![
                let_(2, field(local(0), 0)),
                let_(3, field(local(1), 1)),
                let_(
                    4,
                    block(
                        vec![let_(5, field(local(2), 1)), let_(6, field(local(5), 0))],
                        e(ExprKind::Tuple(vec![local(6), update(local(3), local(5))])),
                    ),
                ),
            ],
            e(ExprKind::Tuple(vec![local(4), local(2)])),
        );
        forward_body(&mut body);
        let p_0 = field(local(0), 0);
        let expected = block(
            vec![
                let_(3, field(local(1), 1)),
                let_(
                    4,
                    block(
                        vec![],
                        e(ExprKind::Tuple(vec![
                            field(field(p_0.clone(), 1), 0),
                            update(local(3), field(p_0.clone(), 1)),
                        ])),
                    ),
                ),
            ],
            e(ExprKind::Tuple(vec![local(4), p_0])),
        );
        assert_eq!(format!("{body:?}"), format!("{expected:?}"));
    }

    /// An unread path binding such as `tail_calls`'s unread-slot disposal
    /// (`let x_unread = x;`) must stay in the block so `middle::rc` can drop
    /// it on merged loop entries.
    #[test]
    fn unread_path_binding_is_kept() {
        // p = 0, unread = 1
        let mut body = block(vec![let_(1, local(0))], e(ExprKind::Tuple(vec![])));
        let expected = body.clone();
        forward_body(&mut body);
        assert_eq!(format!("{body:?}"), format!("{expected:?}"));
    }
}
