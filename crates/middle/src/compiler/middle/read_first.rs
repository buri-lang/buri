//! A read of a list in a call's later argument, run before an earlier argument
//! that hands the list on.
//!
//! ```text
//! pop(ctx, stack).replaceAt(ctx, i, top(stack))
//! // becomes
//! { let read = top(stack); pop(ctx, stack).replaceAt(ctx, i, read) }
//! ```
//!
//! Arguments run first to last, so `pop` ran while `stack` was still to be
//! read by `top`. `pop` found the list shared and copied it. With the read
//! first, `pop` holds the list's last reference and writes in place.
//!
//! **Why it is correct.** A value never changes, so the read answers the same
//! wherever it runs. The argument moved is made only of names, literals,
//! fields, `let`s, matches, `if`s, comparisons and a list's `length` and
//! `get`, which `first`, `last`, `withDefault` and the like are once inlined.
//! None of those has an effect, aborts or fails to finish, so running it before
//! the arguments in front of it does nothing a program can see. Its names are
//! bound outside the call, so none of those arguments binds one.
//!
//! **When it runs.** A direct call's argument is moved when it reads a counted
//! name that an argument before it reads too. Nothing else is rewritten. The
//! native branch only, inside `lower::lend_gets`, whose walk visits every call
//! anyway, and before `rc`, which the moved read is for. A `get` there is
//! already the index it lends.

use crate::compiler::middle::rc::{Answer, Counted};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    self, Expr, ExprKind, Local, Locals, PatKind, Pattern, PrimOp, Stmt,
};
use crate::compiler::semantics::types::{FuncIdx, LocalId};

/// One function's reads to run first.
pub struct ReadFirst<'a> {
    /// Which functions are `list.length`.
    lengths: &'a Dense<FuncIdx, bool>,
    counted: &'a mut dyn Counted,
    locals: &'a mut Locals,
}

impl<'a> ReadFirst<'a> {
    pub fn new(
        lengths: &'a Dense<FuncIdx, bool>,
        counted: &'a mut dyn Counted,
        locals: &'a mut Locals,
    ) -> Self {
        ReadFirst {
            lengths,
            counted,
            locals,
        }
    }

    /// Whether `f` is `list.length`, a read like an index.
    pub fn length_of(&self, f: FuncIdx) -> bool {
        *self.lengths.get(f)
    }

    /// Moves the reads out of a call's `args` into the `let`s it answers,
    /// which [`wrap`] puts in front of the call. Bit `k` of `reading` says
    /// whether argument `k` reads a list, and arguments from 63 on share bit
    /// 63. Only an argument that does is looked at further.
    pub fn at_call(&mut self, args: &mut [Expr], reading: u64) -> Vec<Stmt> {
        let mut stmts = Vec::new();
        for k in 1..args.len() {
            if reading & (1 << k.min(63)) == 0 {
                continue;
            }
            let (before, rest) = args.split_at_mut(k);
            #[expect(clippy::indexing_slicing, reason = "`k` is below `args.len()`")]
            let arg = &mut rest[0];
            if !self.moves(before, arg) {
                continue;
            }
            let (ty, span) = (arg.ty, arg.span);
            let read = self.locals.push(Local {
                name: Name::new("read"),
                ty,
                span,
            });
            let value = std::mem::replace(arg, Expr::new(ExprKind::Local(read), ty, span));
            stmts.push(Stmt::Let {
                pattern: Pattern {
                    kind: PatKind::Bind {
                        local: read,
                        sub: None,
                    },
                    ty,
                    span,
                },
                value,
                span,
            });
        }
        stmts
    }

    /// Whether `arg`, which reads a list, is a read to run before the
    /// arguments `before` it: it is made only of what [`ReadFirst::pure`]
    /// allows, and one of `before` reads a counted name it reads.
    fn moves(&mut self, before: &[Expr], arg: &Expr) -> bool {
        let mut names = Vec::new();
        if !self.pure(arg, &mut names) {
            return false;
        }
        names.retain(|l| before.iter().any(|b| mentions(b, *l)));
        names
            .into_iter()
            .any(|l| self.counted.counted(&self.locals.get(l).ty) == Answer::Yes)
    }

    /// Whether `e` has no effect, never aborts and always finishes. Collects
    /// the names it reads into `names`.
    fn pure(&self, e: &Expr, names: &mut Vec<LocalId>) -> bool {
        match &e.kind {
            ExprKind::Local(l) => {
                names.push(*l);
                true
            }
            ExprKind::Int(..)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Unit => true,
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => {
                self.pure(base, names)
            }
            ExprKind::Block { stmts, tail } => {
                stmts.iter().all(|s| match s {
                    Stmt::Let { value, .. } | Stmt::Expr(value) => self.pure(value, names),
                }) && tail.as_deref().is_none_or(|t| self.pure(t, names))
            }
            ExprKind::If { cond, then, else_ } => {
                self.pure(cond, names) && self.pure(then, names) && self.pure(else_, names)
            }
            ExprKind::Match { scrutinee, arms } => {
                self.pure(scrutinee, names)
                    && arms.iter().all(|a| {
                        a.guard.as_ref().is_none_or(|g| self.pure(g, names))
                            && self.pure(&a.body, names)
                    })
            }
            ExprKind::CallFunc { func, args } if self.length_of(*func) => {
                args.iter().all(|a| self.pure(a, names))
            }
            ExprKind::Index { base, index, .. } => {
                self.pure(base, names) && self.pure(index, names)
            }
            ExprKind::Prim { op, args, .. } => {
                let [a, b] = &**args;
                let safe = match op {
                    PrimOp::Eq
                    | PrimOp::Ne
                    | PrimOp::Lt
                    | PrimOp::Le
                    | PrimOp::Gt
                    | PrimOp::Ge
                    | PrimOp::BitAnd
                    | PrimOp::BitOr
                    | PrimOp::BitXor => true,
                    // A length is far from either end of an `Int`, so a small
                    // number added or taken away can't overflow.
                    PrimOp::Add | PrimOp::Sub => self.length(a) && small(b),
                    PrimOp::Mul | PrimOp::Div | PrimOp::Rem => false,
                };
                safe && self.pure(a, names) && self.pure(b, names)
            }
            _ => false,
        }
    }

    /// Whether `e` is a list's `length`.
    fn length(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::CallFunc { func, .. } if self.length_of(*func))
    }
}

/// `e` with the `let`s [`ReadFirst::at_call`] answered for it in front.
pub fn wrap(e: &mut Expr, stmts: Vec<Stmt>) {
    if stmts.is_empty() {
        return;
    }
    let (ty, span) = (e.ty, e.span);
    let call = std::mem::replace(e, Expr::new(ExprKind::Unit, ty, span));
    *e = Expr::new(
        ExprKind::Block {
            stmts,
            tail: Some(Box::new(call)),
        },
        ty,
        span,
    );
}

/// An `Int` literal under 2^32.
fn small(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Int(v, _) if v.get() < 1 << 32)
}

/// Whether `e` reads the name `l` anywhere. Wherever it does, it may hand it
/// on, as an inlined call does through a `let` of its parameter.
fn mentions(e: &Expr, l: LocalId) -> bool {
    let mut found = false;
    typed::walk(e, &mut |x| {
        found |= matches!(x.kind, ExprKind::Local(m) if m == l)
    });
    found
}
