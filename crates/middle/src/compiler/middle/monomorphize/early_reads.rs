//! A read of a map, a set or a list moved in front of an update of the same
//! collection earlier in its block, so the update is the collection's last
//! use.
//!
//! ```text
//! let m2 = m.insert(ctx, k, v);
//! let had = m.has(k);
//! // becomes
//! let read = m.has(k);
//! let m2 = m.insert(ctx, k, v);
//! let had = read;
//! ```
//!
//! `m` was still read after the insert, so the insert found the map shared
//! and copied it. With the read moved first, the insert holds the map's last
//! reference and writes in place.
//!
//! **Why it is correct.** A value never changes, so the read answers the same
//! wherever it runs. Each read moved is a stdlib collection's `length`,
//! `isEmpty`, `has`, `get`, `contains`, `first` or `last`: it has no effect
//! but its answer, never aborts and always finishes. A read that hashes or
//! compares an element does so only for a primitive one, whose hash and
//! equality are the runtime's own rather than a program's. Its receiver and
//! arguments are each a literal, a name or a field of one, bound before the
//! update. So running it earlier, even on a path that would have left the
//! block first, does nothing a program can see.
//!
//! **When it runs.** Only for a read that runs whenever its statement does,
//! not inside a branch, a lambda or a nested block. It moves in front of the
//! first earlier statement in its block that reads the same collection, or a
//! part of it or something holding it, other than through such a read, when
//! that statement updates the collection: an `insert` or a `remove`, or a
//! list's `push`, `replaceAt`, `insertAt` or `removeAt`. On both backends,
//! outside the standard library, like `upsert.rs`.

use super::Monomorphizer;
use crate::compiler::semantics::resolve::{Checked, Sym};
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Pattern, Stmt};
use crate::compiler::semantics::types::*;

/// The stdlib collections and the reads of each this moves: those that read
/// no element, then those that hash or compare one.
const COLLECTIONS: [(&str, &str, &[&str], &[&str]); 4] = [
    ("core/map", "Map", &["length", "isEmpty"], &["has", "get"]),
    (
        "core/orderedmap",
        "OrderedMap",
        &["length", "isEmpty"],
        &["has", "get"],
    ),
    ("core/set", "Set", &["length", "isEmpty"], &["has"]),
    (
        "core/orderedset",
        "OrderedSet",
        &["length", "isEmpty"],
        &["has"],
    ),
];

/// The updates a read moves in front of, of a map or a set.
const UPDATES: [&str; 2] = ["insert", "remove"];

/// A list's reads this moves: those that read no element, then `contains`.
const LIST_READS: (&[&str], &[&str]) = (
    &["length", "isEmpty", "get", "first", "last"],
    &["contains"],
);

/// The updates a read moves in front of, of a list.
const LIST_UPDATES: [&str; 4] = ["push", "replaceAt", "insertAt", "removeAt"];

/// The reads this moves, of the collections this compilation loaded.
#[derive(Default)]
pub(super) struct EarlyReads {
    /// Reads that answer the same whatever the element type.
    plain: Vec<FnId>,
    /// Reads that hash or compare their second argument, moved only when it
    /// is a primitive.
    keyed: Vec<FnId>,
    /// Updates, which write in place when they hold the last reference.
    updates: Vec<FnId>,
}

impl EarlyReads {
    pub(super) fn find(checked: &Checked, module_paths: &[String]) -> EarlyReads {
        let mut out = EarlyReads::default();
        for (path, ty, plain, keyed) in COLLECTIONS {
            let Some(Sym::Ty(con)) = checked
                .scopes
                .entries()
                .find(|(id, _)| module_paths.get(id.index()).is_some_and(|p| p == path))
                .and_then(|(_, scope)| scope.own.get(ty))
            else {
                continue;
            };
            let method = |name: &&str| checked.tables.method(*con, name);
            out.plain.extend(plain.iter().filter_map(method));
            out.keyed.extend(keyed.iter().filter_map(method));
            out.updates.extend(UPDATES.iter().filter_map(method));
        }
        let list = |name: &&str| checked.tables.array_methods.get(*name).copied();
        out.plain.extend(LIST_READS.0.iter().filter_map(list));
        out.keyed.extend(LIST_READS.1.iter().filter_map(list));
        out.updates.extend(LIST_UPDATES.iter().filter_map(list));
        out
    }
}

impl Monomorphizer<'_> {
    /// Whether [`Monomorphizer::early_reads`] could move anything in the
    /// block: a statement updates a collection, and one after it, or the
    /// tail, runs a read it moves of a collection some statement updates.
    pub(super) fn may_read_early(&self, stmts: &[Stmt], tail: Option<&Expr>) -> bool {
        let Some(first) = self.first_update(stmts) else {
            return false;
        };
        let roots: Vec<LocalId> = stmts
            .iter()
            .skip(first)
            .filter_map(|s| self.updated(s).map(|(root, _)| root))
            .collect();
        let mut found = false;
        let later = stmts
            .iter()
            .skip(first.saturating_add(1))
            .map(stmt_expr)
            .chain(tail);
        for e in later {
            each_unconditional(e, &mut |x| {
                found = found || self.read_call(x).is_some_and(|(r, ..)| roots.contains(&r))
            });
            if found {
                return true;
            }
        }
        false
    }

    /// Moves each read [`Monomorphizer::may_read_early`] looks for in front
    /// of the first earlier statement that reads its collection otherwise,
    /// when that statement updates it, bound to a local of its own.
    pub(super) fn early_reads(
        &mut self,
        stmts: &mut Vec<Stmt>,
        tail: &mut Option<Box<Expr>>,
        targs: &[Ty],
    ) {
        // Each read moved, with the statement it goes in front of.
        let mut moved: Vec<(usize, Stmt)> = Vec::new();
        let first = self.first_update(stmts).unwrap_or(stmts.len());
        for j in first.saturating_add(1)..=stmts.len() {
            let (before, rest) = stmts.split_at_mut(j);
            let Some(e) = rest.first_mut().map(stmt_expr_mut).or(tail.as_deref_mut()) else {
                continue;
            };
            each_unconditional_mut(e, &mut |x| {
                let Some(at) = self.read_early(before, x, targs) else {
                    return;
                };
                let ty = self.sub(&x.ty, targs);
                let span = x.span;
                let local = self.new_local("__read", ty, span);
                let read = std::mem::replace(x, Expr::new(ExprKind::Local(local), x.ty, span));
                let pattern = Pattern {
                    kind: PatKind::Bind { local, sub: None },
                    ty: read.ty,
                    span,
                };
                moved.push((
                    at,
                    Stmt::Let {
                        pattern,
                        value: read,
                        span,
                    },
                ));
            });
        }
        if moved.is_empty() {
            return;
        }
        // In front of their statements, in the order they were read.
        moved.sort_by_key(|(at, _)| *at);
        let mut moved = moved.into_iter().peekable();
        let mut out = Vec::with_capacity(stmts.len().saturating_add(moved.len()));
        for (i, s) in std::mem::take(stmts).into_iter().enumerate() {
            while let Some((_, read)) = moved.next_if(|(at, _)| *at == i) {
                out.push(read);
            }
            out.push(s);
        }
        *stmts = out;
    }

    /// The statement among `before` that `x`, a read this moves, goes in
    /// front of: the first that reads its collection some other way, when it
    /// updates the collection and every name the read reads is bound before
    /// it.
    fn read_early(&self, before: &[Stmt], x: &Expr, targs: &[Ty]) -> Option<usize> {
        let (root, path, args) = self.read_call(x)?;
        if self.keyed(x)
            && !args
                .iter()
                .skip(1)
                .all(|a| primitive(self.sub(&a.ty, targs)))
        {
            return None;
        }
        let (at, s) = before
            .iter()
            .enumerate()
            .find(|(_, s)| self.reads_otherwise(stmt_expr(s), root, &path))?;
        if self.updated(s) != Some((root, path)) {
            return None;
        }
        // A name the read reads, bound at or after `at`, isn't bound yet there.
        let mut late = false;
        for s in before.iter().skip(at) {
            if let Stmt::Let { pattern, .. } = s {
                pattern.each_bind(&mut |l| late = late || args.iter().any(|a| reads(a, l)));
            }
        }
        (!late).then_some(at)
    }

    /// Where the receiver of `x` starts and its fields, with the arguments,
    /// when `x` is a read this moves with a receiver and arguments it can
    /// read earlier.
    fn read_call<'e>(&self, x: &'e Expr) -> Option<(LocalId, Vec<FieldId>, &'e [Expr])> {
        let ExprKind::CallFn { func, args } = &x.kind else {
            return None;
        };
        if !self.early.plain.contains(&func.id) && !self.early.keyed.contains(&func.id) {
            return None;
        }
        let (root, path) = args.first().and_then(place)?;
        args.iter()
            .all(inert)
            .then_some((root, path, args.as_slice()))
    }

    /// The index of the first of `stmts` that updates a collection, outside
    /// the standard library.
    fn first_update(&self, stmts: &[Stmt]) -> Option<usize> {
        if !self.upsert_here {
            return None;
        }
        stmts.iter().position(|s| self.updated(s).is_some())
    }

    /// Where the collection `s` updates starts and its fields, when `s` is
    /// an update of one, such as `let m2 = m.insert(ctx, k, v)`.
    fn updated(&self, s: &Stmt) -> Option<(LocalId, Vec<FieldId>)> {
        match &stmt_expr(s).kind {
            ExprKind::CallFn { func, args } if self.early.updates.contains(&func.id) => {
                args.first().and_then(place)
            }
            _ => None,
        }
    }

    fn keyed(&self, x: &Expr) -> bool {
        matches!(&x.kind, ExprKind::CallFn { func, .. } if self.early.keyed.contains(&func.id))
    }

    /// Whether `e` reads `root` along `path`, a part of that or something
    /// holding it, other than as the receiver of a read this moves. A lambda
    /// counts: what it captures it holds.
    fn reads_otherwise(&self, e: &Expr, root: LocalId, path: &[FieldId]) -> bool {
        if let Some((r, p)) = place(e) {
            let n = p.len().min(path.len());
            return r == root && p.get(..n) == path.get(..n);
        }
        if let Some((_, _, args)) = self.read_call(e).filter(|(r, ..)| *r == root) {
            return args
                .iter()
                .skip(1)
                .any(|a| self.reads_otherwise(a, root, path));
        }
        let mut found = false;
        typed::children(e, &mut |c| {
            found = found || self.reads_otherwise(c, root, path)
        });
        found
    }
}

/// Calls `f` on every node of `e` that runs whenever `e` does: not inside a
/// branch, a lambda or a nested block.
fn each_unconditional(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &e.kind {
        ExprKind::If { cond: first, .. }
        | ExprKind::Match {
            scrutinee: first, ..
        }
        | ExprKind::And { lhs: first, .. }
        | ExprKind::Or { lhs: first, .. } => each_unconditional(first, f),
        ExprKind::Lambda { .. } | ExprKind::Block { .. } => {}
        _ => typed::children(e, &mut |c| each_unconditional(c, f)),
    }
}

/// [`each_unconditional`], for a change. `f` sees a node before its children.
fn each_unconditional_mut(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    f(e);
    match &mut e.kind {
        ExprKind::If { cond: first, .. }
        | ExprKind::Match {
            scrutinee: first, ..
        }
        | ExprKind::And { lhs: first, .. }
        | ExprKind::Or { lhs: first, .. } => each_unconditional_mut(first, f),
        ExprKind::Lambda { .. } | ExprKind::Block { .. } => {}
        _ => typed::children_mut(e, &mut |c| each_unconditional_mut(c, f)),
    }
}

/// The local a name or a chain of field reads starts at, and the fields.
fn place(e: &Expr) -> Option<(LocalId, Vec<FieldId>)> {
    match &e.kind {
        ExprKind::Local(l) => Some((*l, Vec::new())),
        ExprKind::Field { base, index } | ExprKind::TupleIndex { base, index } => {
            let (root, mut path) = place(base)?;
            path.push(*index);
            Some((root, path))
        }
        _ => None,
    }
}

/// A literal, a name or a field of one: reading it earlier reads the same.
fn inert(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Int(..)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit
    ) || place(e).is_some()
}

/// Whether `e` reads the local `l`.
fn reads(e: &Expr, l: LocalId) -> bool {
    place(e).is_some_and(|(r, _)| r == l)
}

/// A primitive type other than a template, whose hash and equality the
/// runtime supplies.
fn primitive(ty: Ty) -> bool {
    matches!(ty.kind(), TyKind::Con(id, _) if id.index() < Prim::Template.con().index())
}

fn stmt_expr(s: &Stmt) -> &Expr {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => value,
    }
}

fn stmt_expr_mut(s: &mut Stmt) -> &mut Expr {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => value,
    }
}
