//! An element read out of a list and written back at the same index, with the
//! list's slot emptied first so the element is the only holder of its parts.
//!
//! ```text
//! let row = rows.getOr(i, []);
//! G { rows: rows.replaceAt(ctx, i, row.replaceAt(ctx, j, v)), .. }
//! ```
//!
//! `row` is a second holder of the list `rows` still holds, so the inner
//! `replaceAt` finds it shared and copies it, once per update. The outer write
//! comes too late to help: it is what releases the list's count.
//!
//! So the write is done early with an empty element, right after the read:
//!
//! ```text
//! let row = rows.getOr(i, []);
//! let emptied = rows.replaceAt(ctx, i, []);
//! G { rows: emptied.replaceAt(ctx, i, row.replaceAt(ctx, j, v)), .. }
//! ```
//!
//! Writing an index twice leaves only the second element, so the list that
//! comes out is the same whatever the first one wrote, and an index out of
//! range changes nothing either time. The early write releases the list's
//! hold on the element, and `row` reaches the inner `replaceAt` unshared.
//!
//! **Why it is correct.** After the early write the list is read nowhere but
//! as the final write's receiver, so no reader sees the empty element. The
//! index is a name or a number, the same value at both writes. The empty
//! element is `middle::vacate`'s placeholder: the element with every counted
//! part replaced by an empty one.
//!
//! **When it runs.** The read is a `let` of an element with a count, typed as
//! the list's elements, whose value reads the list once, with `get`, as
//! `xs.getOr(i, d)` and `xs.get(i).withDefault(d)` do once inlined. A value
//! made from the element, such as one of its fields, is no placeholder. The
//! index is a name or a number, and the rest of the block reads `xs` once: as
//! the receiver of a `replaceAt` at that index that runs whenever the block
//! does. Anything else is left as it was.
//!
//! **The native branch only**, after `split`, which names the list a record
//! held, and before `lower::lend_gets`, which would turn the read into an
//! index.

use crate::compiler::middle::monomorphize::{FuncKind, Program, Shapes};
use crate::compiler::middle::rc::{Answer, Counted};
use crate::compiler::middle::vacate;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    self, Expr, ExprKind, Local, Locals, PatKind, Pattern, Stmt,
};
use crate::compiler::semantics::types::{FuncIdx, LocalId, TyKind};
use crate::hash::Map;

/// What a function call is, to this pass.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Other,
    Get,
    ReplaceAt,
}

pub fn run(program: &mut Program, counted: &mut dyn Counted) {
    let roles: Vec<Role> = program
        .funcs
        .iter()
        .map(|f| match &f.kind {
            FuncKind::Intrinsic(key) if key == "list.get" => Role::Get,
            FuncKind::Intrinsic(key) if key == "list.replaceAt" => Role::ReplaceAt,
            _ => Role::Other,
        })
        .collect();
    if !roles.contains(&Role::ReplaceAt) {
        return;
    }
    let shapes = &program.shapes;
    for f in program.funcs.iter_mut() {
        let FuncKind::Body(body) = &mut f.kind else {
            continue;
        };
        // Most bodies write no element back, and counting every block's reads
        // costs more than this one walk.
        let mut writes = false;
        typed::walk(body, &mut |x| {
            writes |= matches!(x.kind, ExprKind::CallFunc { func, .. }
                if roles.get(func.index()) == Some(&Role::ReplaceAt));
        });
        if !writes {
            continue;
        }
        let mut cx = Elements {
            roles: &roles,
            shapes,
            counted: &mut *counted,
            locals: &mut f.locals,
        };
        cx.walk(body);
    }
}

struct Elements<'a> {
    roles: &'a [Role],
    shapes: &'a Shapes,
    counted: &'a mut dyn Counted,
    locals: &'a mut Locals,
}

/// A read this pass rewrites around: the list, the index and the element's
/// name.
struct Read {
    list: LocalId,
    index: Expr,
    element: LocalId,
}

impl Elements<'_> {
    fn role(&self, f: FuncIdx) -> Role {
        self.roles.get(f.index()).copied().unwrap_or(Role::Other)
    }

    fn walk(&mut self, e: &mut Expr) {
        typed::children_mut(e, &mut |c| self.walk(c));
        let ExprKind::Block { stmts, tail } = &mut e.kind else {
            return;
        };
        // How often each local is read after the statement at hand, kept as
        // the walk goes, so each block is counted once.
        let mut later: Map<LocalId, usize> = Map::default();
        for e in stmts.iter().map(value).chain(tail.as_deref()) {
            count(e, &mut later, 1);
        }
        let mut k = 0;
        while let Some(s) = stmts.get(k) {
            count(value(s), &mut later, -1);
            if let Some((early, list)) = self.early_write(stmts, tail, k, &later) {
                stmts.insert(k.saturating_add(1), early);
                later.remove(&list);
                k = k.saturating_add(1);
            }
            k = k.saturating_add(1);
        }
    }

    /// The early write for the read `stmts[k]`, with the rest of the block
    /// renamed to read the list it answers, if the read is one to rewrite.
    fn early_write(
        &mut self,
        stmts: &mut [Stmt],
        tail: &mut Option<Box<Expr>>,
        k: usize,
        later: &Map<LocalId, usize>,
    ) -> Option<(Stmt, LocalId)> {
        let read = self.read(stmts.get(k)?)?;
        if later.get(&read.list) != Some(&1) {
            return None;
        }
        let (func, ctx) = stmts
            .iter()
            .skip(k.saturating_add(1))
            .map(value)
            .chain(tail.as_deref())
            .find_map(|e| self.write_of(e, &read))?;
        let element = Expr::new(
            ExprKind::Local(read.element),
            self.locals.get(read.element).ty,
            read.index.span,
        );
        let placeholder = vacate::empty(self.shapes, self.counted, &element)?;
        let list_ty = self.locals.get(read.list).ty;
        let span = read.index.span;
        let emptied = self.locals.push(Local {
            name: Name::new("emptied"),
            ty: list_ty,
            span,
        });
        let call = Expr::new(
            ExprKind::CallFunc {
                func,
                args: vec![
                    Expr::new(ExprKind::Local(read.list), list_ty, span),
                    ctx,
                    read.index,
                    placeholder,
                ],
            },
            list_ty,
            span,
        );
        // Every other read of the list is the final write's receiver.
        let rest = stmts.iter_mut().skip(k.saturating_add(1)).map(value_mut);
        for e in rest.chain(tail.as_deref_mut()) {
            rename(e, read.list, emptied);
        }
        let list = read.list;
        let early = Stmt::Let {
            pattern: Pattern {
                kind: PatKind::Bind {
                    local: emptied,
                    sub: None,
                },
                ty: list_ty,
                span,
            },
            value: call,
            span,
        };
        Some((early, list))
    }

    /// `stmts[k]` as a read of an element this pass rewrites around.
    fn read(&mut self, s: &Stmt) -> Option<Read> {
        let Stmt::Let { pattern, value, .. } = s else {
            return None;
        };
        let PatKind::Bind {
            local: element,
            sub: None,
        } = pattern.kind
        else {
            return None;
        };
        // `getOr` and `withDefault` are inlined by now, so the read is a
        // `get` somewhere in the value, its index perhaps a name the inlined
        // body bound.
        let mut bound: Map<LocalId, &Expr> = Map::default();
        let mut gets = Vec::new();
        typed::walk(value, &mut |x| match &x.kind {
            ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let Stmt::Let {
                        pattern:
                            Pattern {
                                kind: PatKind::Bind { local, sub: None },
                                ..
                            },
                        value,
                        ..
                    } = s
                    {
                        bound.insert(*local, value);
                    }
                }
            }
            ExprKind::CallFunc { func, args } if self.role(*func) == Role::Get => {
                gets.push(args.as_slice());
            }
            _ => {}
        });
        let [[list, index]] = gets.as_slice() else {
            return None;
        };
        // The let binds an element, not a value made from one.
        let (ExprKind::Local(list), TyKind::Array(elem)) = (&list.kind, list.ty.kind()) else {
            return None;
        };
        if *elem != pattern.ty {
            return None;
        }
        let list = *list;
        let index = match index.kind {
            ExprKind::Local(l) => bound.get(&l).copied().unwrap_or(index),
            _ => index,
        };
        // A list or an index the value binds itself is out of scope where the
        // block goes on, so no write there reads it and `early_write` finds
        // none.
        if !pure(index) {
            return None;
        }
        if self.counted.counted(&pattern.ty) != Answer::Yes {
            return None;
        }
        Some(Read {
            list,
            index: index.clone(),
            element,
        })
    }

    /// The `replaceAt` that writes `read`'s element back, and the context it
    /// passes, if `e` runs it whenever `e` runs.
    fn write_of(&self, e: &Expr, read: &Read) -> Option<(FuncIdx, Expr)> {
        if let ExprKind::CallFunc { func, args } = &e.kind {
            if let (Role::ReplaceAt, [list, ctx, index, _]) = (self.role(*func), args.as_slice()) {
                if matches!(list.kind, ExprKind::Local(l) if l == read.list)
                    && same(index, &read.index)
                    && pure(ctx)
                {
                    return Some((*func, ctx.clone()));
                }
            }
        }
        let mut found = None;
        strict_children(e, &mut |c| {
            if found.is_none() {
                found = self.write_of(c, read);
            }
        });
        found
    }
}

/// The children of `e` that run whenever `e` does.
fn strict_children<'e>(e: &'e Expr, f: &mut dyn FnMut(&'e Expr)) {
    match &e.kind {
        ExprKind::If { cond, .. } => f(cond),
        ExprKind::Match { scrutinee, .. } => f(scrutinee),
        ExprKind::And { lhs, .. } | ExprKind::Or { lhs, .. } => f(lhs),
        ExprKind::Lambda { .. } | ExprKind::Loop { .. } => {}
        _ => typed::children(e, &mut |c| f(c)),
    }
}

/// A name or a number: the same value wherever it is read.
fn pure(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Local(_) | ExprKind::Int(..) | ExprKind::Unit
    )
}

fn same(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Local(x), ExprKind::Local(y)) => x == y,
        (ExprKind::Int(x, nx), ExprKind::Int(y, ny)) => (x, nx) == (y, ny),
        _ => false,
    }
}

fn value(s: &Stmt) -> &Expr {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => value,
    }
}

fn value_mut(s: &mut Stmt) -> &mut Expr {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => value,
    }
}

/// Adds `by` to the count of each local `e` reads.
fn count(e: &Expr, counts: &mut Map<LocalId, usize>, by: isize) {
    typed::walk(e, &mut |x| {
        if let ExprKind::Local(l) = x.kind {
            let n = counts.entry(l).or_default();
            *n = n.saturating_add_signed(by);
        }
    });
}

fn rename(e: &mut Expr, from: LocalId, to: LocalId) {
    match e.kind {
        ExprKind::Local(l) if l == from => e.kind = ExprKind::Local(to),
        _ => typed::children_mut(e, &mut |c| rename(c, from, to)),
    }
}
