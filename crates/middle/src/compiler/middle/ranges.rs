//! A list parameter that only ever holds a `list.range`, passed as the range's
//! bounds instead.
//!
//! `lower` counts a `list.range` in place of building it where the range is
//! the list of a loop that only reads it (`lower/lists.rs`,
//! `FnLower::counted_range`). A range made once and handed to a function that
//! folds over it every round is not such a source: the loop reads a parameter,
//! and the elements it reads are loads the code generator cannot see are
//! `lo, lo + 1, ...`.
//!
//! So a call `g(.., list.range(ctx, lo, hi), ..)` calls a copy of `g` that takes
//! `ctx`, `lo` and `hi` where `g` took the list, and whose body makes the range
//! where `g` read the parameter. That is only a win, and only invisible, when
//! every read of the parameter in `g` is the list of a chain that `fuse` turns
//! into one counted loop, or the same parameter passed on to `g` itself. Then
//! the copy makes no list at all: each range it names is counted, and a call
//! to itself passes the bounds on.
//!
//! The range is no longer built once, but it is built nowhere, and `ctx` is a
//! read, so evaluating it where the range was is the same. A range whose
//! length overflows memory, which aborted where it was built, is counted.
//!
//! # Where it runs
//!
//! In [`super::derive`], the last native pass allowed to read one function
//! and change another: each function's key is taken after it
//! ([`super::keys`]), so a caller's key covers the copy it now calls, and the
//! copy is a function with a body and a key of its own.

use crate::compiler::middle::fuse::{readonly, Chain};
use crate::compiler::middle::monomorphize::{Func, Program};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{self, Expr, ExprKind, Local};
use crate::compiler::semantics::types::{FuncIdx, LocalId, Ty};
use crate::diagnostics::{Invariant as _, Span};

/// One copy: function `g` with its parameter `at` given as the bounds of
/// calls of the `list.range` instance `range`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Want {
    g: FuncIdx,
    at: usize,
    range: FuncIdx,
}

/// Makes the copies, and points each call that passes a range at its copy.
pub fn run(program: &mut Program) {
    let ranged = (program.funcs.entries()).any(|(_, f)| f.intrinsic_key() == Some("list.range"));
    if !ranged {
        return;
    }
    let mut wants: Vec<(Want, [Ty; 3])> = Vec::new();
    for (_, f) in program.funcs.entries() {
        let Some(body) = f.body() else { continue };
        typed::walk(body, &mut |e| {
            let ExprKind::CallFunc { func, args } = &e.kind else {
                return;
            };
            for (at, a) in args.iter().enumerate() {
                if let Some((range, [ctx, lo, hi])) = range_call(&program.funcs, a) {
                    let want = Want {
                        g: *func,
                        at,
                        range,
                    };
                    if !wants.iter().any(|(w, _)| *w == want) {
                        wants.push((want, [ctx.ty, lo.ty, hi.ty]));
                    }
                }
            }
        });
    }
    let mut copies: Vec<(Want, FuncIdx)> = Vec::new();
    for (want, tys) in wants {
        let Some(p) = qualifies(program, want) else {
            continue;
        };
        let n = copies.iter().filter(|(w, _)| w.g == want.g).count();
        let copy = copy(program, want, p, tys, n);
        copies.push((want, copy));
    }
    if copies.is_empty() {
        return;
    }
    let made: Vec<FuncIdx> = copies.iter().map(|(_, c)| *c).collect();
    for i in program.funcs.ids() {
        if made.contains(&i) {
            continue;
        }
        let Some(mut body) = program.funcs.get_mut(i).take_body() else {
            continue;
        };
        redirect(&mut body, &program.funcs, &copies);
        program.funcs.get_mut(i).set_body(body);
    }
}

/// The `list.range` instance a `list.range(ctx, lo, hi)` call is, and its
/// arguments, where `ctx` is a read.
fn range_call<'e>(funcs: &Dense<FuncIdx, Func>, e: &'e Expr) -> Option<(FuncIdx, &'e [Expr; 3])> {
    let ExprKind::CallFunc { func, args } = &e.kind else {
        return None;
    };
    let args: &[Expr; 3] = args.as_slice().try_into().ok()?;
    let [ctx, _, _] = args;
    let ranged = funcs.get(*func).intrinsic_key() == Some("list.range") && readonly(ctx);
    ranged.then_some((*func, args))
}

/// Whether every read of `want.g`'s parameter `want.at` is the list of a
/// chain that looks like it fuses into one counted loop, or the parameter
/// passed on to `g` itself in the same place — and there is at least one of
/// the first, and `g` passes nothing else there. The parameter, where they
/// are.
#[expect(
    clippy::indexing_slicing,
    reason = "`want.at` is an argument of a call to `g`, which has as many parameters, as each of its calls and jumps back has arguments"
)]
fn qualifies(program: &Program, want: Want) -> Option<LocalId> {
    let g = program.funcs.get(want.g);
    let (body, p) = (g.body()?, g.params[want.at]);
    let chain = Chain {
        funcs: &program.funcs,
    };
    let (mut reads, mut passed, mut counted) = (0usize, 0usize, 0usize);
    let mut ok = true;
    let mut pass = |args: &[Expr]| {
        let in_place = local(&args[want.at]) == Some(p);
        ok &= in_place;
        passed = passed.saturating_add(usize::from(in_place));
    };
    typed::walk(body, &mut |e| match &e.kind {
        ExprKind::Local(l) => reads = reads.saturating_add(usize::from(*l == p)),
        ExprKind::Continue {
            func: None, args, ..
        } => pass(args),
        ExprKind::CallFunc { func, args } => {
            if *func == want.g {
                pass(args);
            }
            let source = chain.counted_source(*func, args).and_then(local);
            counted = counted.saturating_add(usize::from(source == Some(p)));
        }
        _ => {}
    });
    (ok && counted > 0 && reads == passed.saturating_add(counted)).then_some(p)
}

/// The local `e` reads, if it is a read of one.
fn local(e: &Expr) -> Option<LocalId> {
    match e.kind {
        ExprKind::Local(l) => Some(l),
        _ => None,
    }
}

/// Mints `want.g`'s copy, the `n`th of `g`'s, with `ctx` and the bounds at
/// the types `tys` in place of its parameter `p`, and answers it.
fn copy(program: &mut Program, want: Want, p: LocalId, tys: [Ty; 3], n: usize) -> FuncIdx {
    let mut f = program.funcs.get(want.g).clone();
    f.symbol = format!("{}$range{n}", f.symbol);
    let span = f.span;
    let list_ty = f.locals.get(p).ty;
    let [c, l, h] = tys;
    let bounds = [("ctx", c), ("lo", l), ("hi", h)].map(|(name, ty)| {
        f.locals.push(Local {
            name: Name::new(name),
            ty,
            span,
        })
    });
    f.params.splice(want.at..=want.at, bounds);
    let mut body = f
        .take_body()
        .or_ice("a function `qualifies` read has a body");
    let index = program.funcs.push(f);
    let site = Site {
        want,
        index,
        p,
        bounds,
        tys,
        list_ty,
        span,
    };
    site.rewrite(&mut body);
    program.funcs.get_mut(index).set_body(body);
    index
}

/// What a copy's body is rewritten with.
struct Site {
    want: Want,
    /// The copy.
    index: FuncIdx,
    /// The parameter the copy no longer has.
    p: LocalId,
    /// `ctx`, `lo` and `hi`, the parameters it has in `p`'s place.
    bounds: [LocalId; 3],
    tys: [Ty; 3],
    list_ty: Ty,
    span: Span,
}

impl Site {
    /// The bounds, as arguments.
    fn bounds(&self) -> Vec<Expr> {
        self.bounds
            .iter()
            .zip(self.tys)
            .map(|(l, ty)| Expr::new(ExprKind::Local(*l), ty, self.span))
            .collect()
    }

    /// `qualifies` saw every read of `p` be a chain's list or passed back
    /// in place, and every jump back and call to `g` pass `p` there.
    fn rewrite(&self, e: &mut Expr) {
        let at = self.want.at;
        match &mut e.kind {
            ExprKind::Local(l) if *l == self.p => {
                *e = Expr::new(
                    ExprKind::CallFunc {
                        func: self.want.range,
                        args: self.bounds(),
                    },
                    self.list_ty,
                    self.span,
                );
                return;
            }
            ExprKind::Continue {
                func: None, args, ..
            } => {
                args.splice(at..=at, self.bounds());
            }
            ExprKind::CallFunc { func, args } if *func == self.want.g => {
                *func = self.index;
                args.splice(at..=at, self.bounds());
            }
            _ => {}
        }
        typed::children_mut(e, &mut |c| self.rewrite(c));
    }
}

/// Points each call that passes a range where a copy takes its bounds at
/// the copy.
fn redirect(e: &mut Expr, funcs: &Dense<FuncIdx, Func>, copies: &[(Want, FuncIdx)]) {
    if let ExprKind::CallFunc { func, args } = &mut e.kind {
        let found = copies.iter().find_map(|(w, copy)| {
            let (range, bounds) = range_call(funcs, args.get(w.at)?)?;
            (w.g == *func && range == w.range).then(|| (w.at, *copy, bounds.to_vec()))
        });
        if let Some((at, copy, bounds)) = found {
            args.splice(at..=at, bounds);
            *func = copy;
        }
    }
    typed::children_mut(e, &mut |c| redirect(c, funcs, copies));
}
