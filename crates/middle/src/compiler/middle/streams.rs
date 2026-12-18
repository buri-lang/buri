//! A list built only for folds to walk, folded as it is built.
//!
//! `let words = text.words(ctx)` builds a list of every word in `text`, and
//! `frequencies(ctx, words)` and `words.length()` then walk it. The list is
//! all of the program's peak memory, and nothing but those walks reads it.
//!
//! A *builder* is a function with a list parameter `acc` that it only pushes
//! onto where it jumps back to itself, passes on as is, or answers. Handed the
//! empty list there, it answers what it pushed, in order. So a fold over that
//! list is the builder with `acc` the fold's accumulator and each push a step
//! of the fold, and a length is the builder counting its pushes.
//!
//! So where `let xs = g(.., [], ..)` calls a builder and every later read of
//! `xs` is the list of a `length`, `fold` or `foldCtx`, or is handed to a
//! function whose parameter is only ever that, the `let` binds `g`'s other
//! arguments instead. A read then calls a copy of `g` that does what it did,
//! and a function handed the list is called as a copy that takes those
//! arguments. The list is never built.
//!
//! A copy walks again what `g` walked, which costs about what building did,
//! so `g` runs once. Every `length` reads a count that one walk makes where
//! the `let` was: a walk that only counts, or the one other read, moved there
//! and counting as it goes, answering a pair. A list two other reads walk, or
//! a function handed it walks twice, is still built.
//!
//! That is only invisible when nothing in between can be seen. A walk runs
//! where the list was built or later, so no expression from the `let` to the
//! last read may have a type that hands over an effect, an allocator's aside
//! (SPEC 10.2), and neither may a parameter of `g` or of a function handed the
//! list. Then nothing can act on the world in between, and the walk, which
//! can't either, answers the same wherever it runs.
//!
//! # Where it runs
//!
//! In [`super::derive`], after [`super::ranges`] and for its reason: it reads
//! one function and changes another, and each copy is a function with a body
//! and a key of its own. Before `fuse` and `closures`, so a fold's step is
//! still the lambda the copy writes in place of each push.

use crate::compiler::middle::monomorphize::{Effects, Func, Program};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    self, Expr, ExprKind, Local, Magnitude, PatKind, Pattern, PrimOp, Stmt,
};
use crate::compiler::semantics::types::{FieldId, FuncIdx, LocalId, Prim, Ty, TyKind};
use crate::diagnostics::{Invariant as _, Span};
use crate::hash::Map;

/// The `core/list` operations this pass reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Push,
    Empty,
    Length,
    Fold,
    FoldCtx,
}

fn op_of(f: &Func) -> Option<Op> {
    match f.intrinsic_key()? {
        "list.push" => Some(Op::Push),
        "list.empty" => Some(Op::Empty),
        "list.length" => Some(Op::Length),
        "list.fold" => Some(Op::Fold),
        "list.foldCtx" => Some(Op::FoldCtx),
        _ => None,
    }
}

/// Folds each list a builder makes only for folds to walk as it is built.
pub fn run(program: &mut Program) {
    let ops: Dense<FuncIdx, Option<Op>> = program.funcs.map(op_of);
    if !ops.iter().any(|o| *o == Some(Op::Push)) {
        return;
    }
    // A builder answers a list of the type it takes, and a call hands it an
    // empty one; only a body with such a call is looked at again.
    let may_build = program.funcs.map(|f| {
        f.body().is_some()
            && matches!(f.ret.kind(), TyKind::Array(_))
            && f.params.iter().any(|p| f.locals.get(*p).ty == f.ret)
    });
    if !may_build.iter().any(|b| *b) {
        return;
    }
    let calling: Vec<FuncIdx> = (program.funcs.entries())
        .filter(|(_, f)| {
            let mut found = false;
            if let Some(body) = f.body() {
                typed::walk(body, &mut |e| {
                    found |= matches!(&e.kind, ExprKind::CallFunc { func, args }
                        if *may_build.get(*func) && args.iter().any(|a| empty(&ops, a)));
                });
            }
            found
        })
        .map(|(i, _)| i)
        .collect();
    let mut pass = Pass {
        ops,
        effects: std::mem::take(&mut program.shapes.effects),
        builders: Map::default(),
        handed: Map::default(),
    };
    for i in calling {
        let mut body = program
            .funcs
            .get_mut(i)
            .take_body()
            .or_ice("a body was walked");
        pass.function(program, i, &mut body);
        program.funcs.get_mut(i).set_body(body);
    }
    program.shapes.effects = pass.effects;
}

/// Whether `a` is an empty list.
fn empty(ops: &Dense<FuncIdx, Option<Op>>, a: &Expr) -> bool {
    match &a.kind {
        ExprKind::CallFunc { func, args } => args.is_empty() && *ops.get(*func) == Some(Op::Empty),
        ExprKind::Array { elems, .. } => elems.is_empty(),
        _ => false,
    }
}

struct Pass {
    ops: Dense<FuncIdx, Option<Op>>,
    effects: Effects,
    /// Each function asked about, and its `acc` parameter if it is a builder.
    builders: Map<FuncIdx, Option<usize>>,
    /// Each function and parameter asked about, and how many walks read the
    /// parameter if walks are all that read it.
    handed: Map<(FuncIdx, usize), Option<usize>>,
}

/// One read of the list.
enum Read {
    /// The list of `length`.
    Length,
    /// The list of `fold` or `foldCtx`.
    Fold,
    /// An argument to a function whose parameter only this many walks read.
    Handed(usize),
}

/// The reads of a list, by kind.
#[derive(Default)]
struct Tally {
    lengths: usize,
    /// How many times the builder would run for the reads other than
    /// `length`s.
    scans: usize,
    /// The type a `length` answers.
    int: Option<Ty>,
}

impl Tally {
    fn reads(&self) -> usize {
        self.lengths.saturating_add(self.scans)
    }
}

/// A builder call a `let` binds, and what replaces its list.
struct Built {
    g: FuncIdx,
    acc: usize,
    /// The locals the builder's other arguments are bound to, by position;
    /// `None` at `acc`.
    args: Vec<Option<(LocalId, Ty)>>,
    /// What each `length` of the list becomes, once one walk counts it.
    counted: Option<Expr>,
    /// The `Int` type each walk also counts in, answering a pair, if any.
    count: Option<Ty>,
    span: Span,
}

impl Pass {
    /// Rewrites each qualifying `let` in `e`, of function `i`.
    fn function(&mut self, program: &mut Program, i: FuncIdx, e: &mut Expr) {
        if let ExprKind::Block { stmts, tail } = &mut e.kind {
            let mut s = 0;
            while s < stmts.len() {
                s = self.block_let(program, i, stmts, tail, s);
            }
        }
        typed::children_mut(e, &mut |c| self.function(program, i, c));
    }

    /// Whether `stmts[s]` binds a builder's list that only walks read, and if
    /// so, the rewrite. Answers the index of the next statement to look at.
    fn block_let(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        stmts: &mut Vec<Stmt>,
        tail: &mut Option<Box<Expr>>,
        s: usize,
    ) -> usize {
        let Some(Stmt::Let { pattern, value, .. }) = stmts.get(s) else {
            return s.saturating_add(1);
        };
        let PatKind::Bind {
            local: xs,
            sub: None,
        } = pattern.kind
        else {
            return s.saturating_add(1);
        };
        let Some(ExprKind::CallFunc { func: g, args }) = call_of(value).map(|c| &c.kind) else {
            return s.saturating_add(1);
        };
        let g = *g;
        let Some(acc) = self.builder(program, g) else {
            return s.saturating_add(1);
        };
        if !args.get(acc).is_some_and(|a| empty(&self.ops, a)) {
            return s.saturating_add(1);
        }
        // The list's name and each name a `let` gives it again, as the
        // inliner binds a parameter to its argument.
        let mut names = vec![xs];
        for st in stmts.iter().skip(s.saturating_add(1)) {
            names.extend(alias_of(st, &names));
            each_stmt_expr(st, &mut |e| aliases(e, &mut names));
        }
        if let Some(t) = tail.as_deref() {
            aliases(t, &mut names);
        }
        let xs = names.as_slice();
        // Every later read, and the last statement holding one.
        let mut last = None;
        let mut ok = true;
        let mut tally = Tally::default();
        for (k, st) in stmts.iter().enumerate().skip(s.saturating_add(1)) {
            if is_alias(st, xs) {
                continue;
            }
            let before = tally.reads();
            each_stmt_expr(st, &mut |e| {
                ok &= self.reads(program, e, xs, false, &mut tally)
            });
            if tally.reads() > before {
                last = Some(k);
            }
        }
        let before = tally.reads();
        if let Some(t) = tail.as_deref() {
            ok &= self.reads(program, t, xs, false, &mut tally);
        }
        let in_tail = tally.reads() > before;
        // The builder runs once: for the one read that isn't a `length`,
        // which also counts for every `length`, or for the `length`s alone.
        if !ok || tally.reads() == 0 || tally.scans > 1 {
            return s.saturating_add(1);
        }
        let paired = tally.scans == 1 && tally.lengths > 0;
        if paired && !self.hoistable(program, stmts, tail.as_deref(), s, xs) {
            return s.saturating_add(1);
        }
        // A read surely runs, so whatever building would have stopped at,
        // the first walk still stops at, before anything can be seen.
        let (mut sure, mut escapes) = (false, false);
        for st in stmts.iter().skip(s.saturating_add(1)) {
            each_stmt_expr(st, &mut |e| {
                sure = surely_reads(e, &|c| reads_list(c, xs));
                escapes = escapes_early(e);
            });
            if sure || escapes {
                break;
            }
        }
        if !sure
            && (escapes
                || !tail
                    .as_deref()
                    .is_some_and(|t| surely_reads(t, &|c| reads_list(c, xs))))
        {
            return s.saturating_add(1);
        }
        // Nothing from the `let` to the last read hands over an effect.
        let end = if in_tail {
            stmts.len()
        } else {
            last.map_or(s, |l| l.saturating_add(1))
        };
        let mut quiet = true;
        for st in stmts.iter().take(end).skip(s) {
            each_stmt_expr(st, &mut |e| quiet &= self.quiet(e));
        }
        if in_tail {
            quiet &= tail.as_deref().is_none_or(|t| self.quiet(t));
        }
        if !quiet {
            return s.saturating_add(1);
        }

        // Bind the builder's other arguments, in order, where the `let` was.
        let (value, span) = let_mut(stmts.get_mut(s)).or_ice("the list's `let` is where it was");
        // A call the inliner pasted is a block of its arguments' `let`s and
        // the call. A block's statements run before the call either way, so
        // they go first.
        let mut lets = match &mut value.kind {
            ExprKind::Block { stmts: inner, .. } => std::mem::take(inner),
            _ => Vec::new(),
        };
        let args = std::mem::take(
            call_of_mut(value)
                .and_then(args_mut)
                .or_ice("the list's `let` is a call"),
        );
        let locals = &mut program.funcs.get_mut(i).locals;
        let mut bound = Vec::new();
        for (k, a) in args.into_iter().enumerate() {
            if k == acc {
                bound.push(None);
                continue;
            }
            let l = locals.push(Local {
                name: Name::new("built"),
                ty: a.ty,
                span,
            });
            bound.push(Some((l, a.ty)));
            lets.push(Stmt::Let {
                pattern: Pattern {
                    kind: PatKind::Bind {
                        local: l,
                        sub: None,
                    },
                    ty: a.ty,
                    span,
                },
                value: a,
                span,
            });
        }
        let mut built = Built {
            g,
            acc,
            args: bound,
            counted: None,
            count: None,
            span,
        };
        // One walk, where the list was built, counts for every `length`: a
        // count alone, or the one other read, hoisted, answering a pair.
        if let Some(int) = tally.int.filter(|_| tally.lengths > 0) {
            let l = program.funcs.get_mut(i).locals.push(Local {
                name: Name::new("walked"),
                ty: int,
                span,
            });
            let (value, ty) = if paired {
                let host = take_host(&self.ops, stmts, tail, s, xs, l, int)
                    .or_ice("a hoistable read is in the block");
                self.call_host(program, i, host, &mut built, int)
            } else {
                let unit = Expr::new(ExprKind::Unit, Ty::UNIT, span);
                self.walk_call(program, i, vec![unit], &built, int, span)
            };
            program.funcs.get_mut(i).locals.get_mut(l).ty = ty;
            lets.push(Stmt::Let {
                pattern: Pattern {
                    kind: PatKind::Bind {
                        local: l,
                        sub: None,
                    },
                    ty,
                    span,
                },
                value: Expr::new(value, ty, span),
                span,
            });
            let n = Expr::new(ExprKind::Local(l), ty, span);
            built.counted = Some(if paired { tuple_index(n, 1, int) } else { n });
        }
        let next = s.saturating_add(lets.len());
        stmts.splice(s..=s, lets);
        let mut k = 0usize;
        stmts.retain(|st| {
            k = k.saturating_add(1);
            k <= next || !is_alias(st, xs)
        });
        for st in stmts.iter_mut().skip(next) {
            each_stmt_expr_mut(st, &mut |e| self.replace(program, i, e, xs, &built));
        }
        if let Some(t) = tail.as_deref_mut() {
            self.replace(program, i, t, xs, &built);
        }
        next
    }

    /// Whether every read of `xs` in `e` is a walk's list or handed to a
    /// function that only walks it, outside any lambda, counting them.
    fn reads(
        &mut self,
        program: &Program,
        e: &Expr,
        xs: &[LocalId],
        lambda: bool,
        n: &mut Tally,
    ) -> bool {
        match &e.kind {
            ExprKind::Local(l) if xs.contains(l) => return false,
            ExprKind::Lambda { captures, body, .. } => {
                return !captures.iter().any(|c| xs.contains(c))
                    && self.reads(program, body, xs, true, n);
            }
            ExprKind::Block { stmts, tail } => {
                let mut ok = true;
                for st in stmts {
                    if !is_alias(st, xs) {
                        each_stmt_expr(st, &mut |e| ok &= self.reads(program, e, xs, lambda, n));
                    }
                }
                return ok
                    && tail
                        .as_deref()
                        .is_none_or(|t| self.reads(program, t, xs, lambda, n));
            }
            ExprKind::CallFunc { func, args } if !lambda => {
                let mut ok = true;
                for (k, a) in args.iter().enumerate() {
                    if is_name(a, xs) {
                        match self.read(program, *func, k) {
                            Some(Read::Length) => {
                                n.lengths = n.lengths.saturating_add(1);
                                n.int = Some(e.ty);
                            }
                            Some(Read::Fold) => n.scans = n.scans.saturating_add(1),
                            Some(Read::Handed(walks)) => n.scans = n.scans.saturating_add(walks),
                            None => ok = false,
                        }
                    } else {
                        ok &= self.reads(program, a, xs, lambda, n);
                    }
                }
                return ok;
            }
            _ => {}
        }
        let mut ok = true;
        typed::children(e, &mut |c| ok = ok && self.reads(program, c, xs, lambda, n));
        ok
    }

    /// What a call of `func` with the list at `k` is, if one this pass
    /// rewrites.
    fn read(&mut self, program: &Program, func: FuncIdx, k: usize) -> Option<Read> {
        match (self.ops.get(func), k) {
            (Some(Op::Length), 0) => Some(Read::Length),
            (Some(Op::Fold | Op::FoldCtx), 0) => Some(Read::Fold),
            (Some(_), _) => None,
            (None, _) => self.walks(program, func, k).map(Read::Handed),
        }
    }

    /// How many walks read `f`'s parameter `k`, if every read of it is the
    /// list of a walk and none of `f`'s parameters hands over an effect.
    fn walks(&mut self, program: &Program, f: FuncIdx, k: usize) -> Option<usize> {
        if let Some(known) = self.handed.get(&(f, k)) {
            return *known;
        }
        let func = program.funcs.get(f);
        let answer = func.body().and_then(|body| {
            let p = func.params.get(k).copied();
            let quiet = func.params.iter().all(|q| {
                !self
                    .effects
                    .carries_more_than_memory(&func.locals.get(*q).ty)
            });
            let (mut walks, mut all) = (0usize, 0usize);
            let mut captured = false;
            typed::walk(body, &mut |e| match &e.kind {
                ExprKind::Local(l) if Some(*l) == p => all = all.saturating_add(1),
                ExprKind::Lambda { captures, .. } => {
                    captured |= p.is_some_and(|p| captures.contains(&p));
                }
                ExprKind::CallFunc { func, args } => {
                    let walk = matches!(
                        self.ops.get(*func),
                        Some(Op::Length | Op::Fold | Op::FoldCtx)
                    );
                    let first = args.first().is_some_and(|a| local(a) == p);
                    walks = walks.saturating_add(usize::from(walk && first));
                }
                _ => {}
            });
            (quiet
                && !captured
                && walks > 0
                && walks == all
                && p.is_some_and(|p| surely_reads(body, &|c| reads_list(c, &[p]))))
            .then_some(walks)
        });
        self.handed.insert((f, k), answer);
        answer
    }

    /// The `acc` parameter of `g`, if `g` is a builder: [the module
    /// docs](self).
    fn builder(&mut self, program: &Program, g: FuncIdx) -> Option<usize> {
        if let Some(known) = self.builders.get(&g) {
            return *known;
        }
        let f = program.funcs.get(g);
        let answer = f.body().and_then(|body| {
            let quiet = f
                .params
                .iter()
                .all(|p| !self.effects.carries_more_than_memory(&f.locals.get(*p).ty));
            if !quiet || !matches!(f.ret.kind(), TyKind::Array(_)) {
                return None;
            }
            f.params
                .iter()
                .enumerate()
                .find(|&(k, &p)| f.locals.get(p).ty == f.ret && self.accumulates(body, g, k, p))
                .map(|(k, _)| k)
        });
        self.builders.insert(g, answer);
        answer
    }

    /// Whether `body`, of function `g`, only answers its parameter `p` at
    /// position `k`, passes it on in place, or pushes onto it once, where it
    /// jumps back to `g`; and passes nothing else there, and answers nothing
    /// but `p` or a jump back. One push, so the step is written out once.
    fn accumulates(&self, body: &Expr, g: FuncIdx, k: usize, p: LocalId) -> bool {
        let (mut all, mut answered, mut kept, mut pushed) = (0usize, 0usize, 0usize, 0usize);
        let mut ok = true;
        tails(body, &mut |t| match &t.kind {
            ExprKind::Local(l) if *l == p => answered = answered.saturating_add(1),
            ExprKind::Continue { .. } => {}
            _ => ok = false,
        });
        let mut again = |args: &[Expr]| {
            match args.get(k) {
                Some(a) if local(a) == Some(p) => kept = kept.saturating_add(1),
                Some(a) if self.push_onto(a, p).is_some() => pushed = pushed.saturating_add(1),
                _ => return false,
            }
            true
        };
        typed::walk(body, &mut |e| match &e.kind {
            ExprKind::Local(l) if *l == p => all = all.saturating_add(1),
            ExprKind::Loop { entries } => ok &= entries.len() == 1,
            ExprKind::Continue { func, args, .. } => ok &= func.is_none() && again(args),
            ExprKind::CallFunc { func, .. } if *func == g => ok = false,
            ExprKind::Lambda { .. } => ok = false,
            _ => {}
        });
        ok && pushed == 1 && all == answered.saturating_add(kept).saturating_add(pushed)
    }

    /// The element of `list.push(p, ctx, element)`, if `e` is that with a
    /// `ctx` that is a read.
    fn push_onto<'e>(&self, e: &'e Expr, p: LocalId) -> Option<&'e Expr> {
        let ExprKind::CallFunc { func, args } = &e.kind else {
            return None;
        };
        let [list, ctx, element] = args.as_slice() else {
            return None;
        };
        let push = *self.ops.get(*func) == Some(Op::Push);
        (push && local(list) == Some(p) && crate::compiler::middle::fuse::readonly(ctx))
            .then_some(element)
    }

    /// Whether no expression in `e` hands over an effect.
    fn quiet(&self, e: &Expr) -> bool {
        let mut quiet = true;
        typed::walk(e, &mut |c| {
            quiet &= !self.effects.carries_more_than_memory(&c.ty);
        });
        quiet
    }

    /// Replaces each read of `xs` in `e`, of function `i`, with the walk over
    /// `built`.
    fn replace(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        e: &mut Expr,
        xs: &[LocalId],
        built: &Built,
    ) {
        if let ExprKind::Block { stmts, .. } = &mut e.kind {
            stmts.retain(|st| !is_alias(st, xs));
        }
        if let ExprKind::CallFunc { func, args } = &mut e.kind {
            let func = *func;
            let at = args.iter().position(|a| is_name(a, xs));
            if let Some(k) = at {
                if let Some(n) = built
                    .counted
                    .as_ref()
                    .filter(|_| *self.ops.get(func) == Some(Op::Length))
                {
                    *e = n.clone();
                    return;
                }
                let args = std::mem::take(args);
                let (call, ty) = match self.ops.get(func) {
                    Some(_) => self.walk_call(program, i, args, built, e.ty, e.span),
                    None => self.handed_call(program, func, k, args, built),
                };
                e.kind = call;
                e.ty = ty;
                typed::children_mut(e, &mut |c| self.replace(program, i, c, xs, built));
                return;
            }
        }
        typed::children_mut(e, &mut |c| self.replace(program, i, c, xs, built));
    }

    /// The call of a copy of the builder that does the walk `walk(xs, ..)`
    /// is, in function `i`, whose `rest` operands follow the list, and its
    /// type.
    fn walk_call(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        walk: Vec<Expr>,
        built: &Built,
        ty: Ty,
        span: Span,
    ) -> (ExprKind, Ty) {
        let mut rest = walk.into_iter().skip(1);
        let mut args: Vec<Expr> = built
            .args
            .iter()
            .map(|a| a.map(|(l, t)| Expr::new(ExprKind::Local(l), t, span)))
            .map(|a| a.unwrap_or_else(|| Expr::new(ExprKind::Unit, Ty::UNIT, span)))
            .collect();
        let (step, extra) = match rest.len() {
            0 => {
                let zero = Expr::new(ExprKind::Int(Magnitude::new(0), false), ty, span);
                (Step::Count(ty), (zero, Vec::new()))
            }
            2 => {
                let (f, init) = (
                    rest.next().or_ice("a fold's step"),
                    rest.next().or_ice("a fold's start"),
                );
                (Step::Fold(f, None), (init, Vec::new()))
            }
            _ => {
                let c = rest.next().or_ice("a fold's context");
                let (f, init) = (
                    rest.next().or_ice("a fold's step"),
                    rest.next().or_ice("a fold's start"),
                );
                (Step::Fold(f, Some(c.ty)), (init, vec![c]))
            }
        };
        let (init, mut more) = extra;
        let (copy, captured) = self.copy(program, i, built, step, init.ty);
        let ty = program.funcs.get(copy).ret;
        *args
            .get_mut(built.acc)
            .or_ice("a builder's list is an argument") = init;
        args.append(&mut more);
        args.extend(
            captured
                .into_iter()
                .map(|(l, t)| Expr::new(ExprKind::Local(l), t, span)),
        );
        args.extend(
            built
                .count
                .map(|int| Expr::new(ExprKind::Int(Magnitude::new(0), false), int, span)),
        );
        (ExprKind::CallFunc { func: copy, args }, ty)
    }

    /// The call that does `host`, the one read of the list other than its
    /// `length`s, in function `i`, and also counts the list: [`take_host`].
    fn call_host(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        host: (FuncIdx, usize, Vec<Expr>, Ty),
        built: &mut Built,
        int: Ty,
    ) -> (ExprKind, Ty) {
        let (func, k, args, ty) = host;
        built.count = Some(int);
        let call = match self.ops.get(func) {
            Some(_) => self.walk_call(program, i, args, built, ty, built.span),
            None => self.handed_call(program, func, k, args, built),
        };
        built.count = None;
        call
    }

    /// Whether the one read of the list at `stmts[s]` other than its
    /// `length`s may run where the list is built, answering its own result
    /// and the count: it surely runs, a handed function answers its walk,
    /// and its other operands read neither the list nor a local bound after.
    fn hoistable(
        &mut self,
        program: &Program,
        stmts: &[Stmt],
        tail: Option<&Expr>,
        s: usize,
        xs: &[LocalId],
    ) -> bool {
        let mut later = Vec::new();
        for st in stmts.iter().skip(s.saturating_add(1)) {
            match st {
                Stmt::Let { pattern, value, .. } => {
                    pattern.binds(&mut later);
                    binds(value, &mut later);
                }
                Stmt::Expr(value) => binds(value, &mut later),
            }
        }
        if let Some(t) = tail {
            binds(t, &mut later);
        }
        let ops = &self.ops;
        let hit = |c: &Expr| host_of(ops, c, xs).is_some();
        let mut host = None;
        let mut find = |e: &Expr| {
            typed::walk(e, &mut |c| {
                if host.is_none() {
                    host = host_of(ops, c, xs)
                        .map(|(f, k, args)| (f, k, operands_free(args, k, &later, xs)));
                }
            });
        };
        let (mut sure, mut escapes) = (false, false);
        for st in stmts.iter().skip(s.saturating_add(1)) {
            each_stmt_expr(st, &mut |e| {
                sure = surely_reads(e, &hit);
                escapes = escapes_early(e);
                find(e);
            });
            if sure || escapes {
                break;
            }
        }
        if !sure && !escapes {
            sure = tail.is_some_and(|t| surely_reads(t, &hit));
            tail.into_iter().for_each(&mut find);
        }
        let Some((func, k, free)) = host.filter(|_| sure) else {
            return false;
        };
        free && (self.ops.get(func).is_some() || {
            let f = program.funcs.get(func);
            let p = f.params.get(k).copied();
            f.body()
                .is_some_and(|b| p.is_some_and(|p| answers_walk(&self.ops, b, p)))
        })
    }

    /// The call of `f`'s copy that takes the builder's arguments where `f`
    /// took the list, at `k`, and its type.
    fn handed_call(
        &mut self,
        program: &mut Program,
        f: FuncIdx,
        k: usize,
        mut args: Vec<Expr>,
        built: &Built,
    ) -> (ExprKind, Ty) {
        let count = built.count;
        let span = built.span;
        let params: Vec<(LocalId, Ty)> = built.args.iter().flatten().copied().collect();
        let mut copy = program.funcs.get(f).clone();
        copy.symbol = format!("{}$built{}", copy.symbol, program.funcs.len());
        let p = *copy.params.get(k).or_ice("a handed list is a parameter");
        let fresh: Vec<(LocalId, Ty)> = params
            .iter()
            .map(|(_, t)| {
                let l = copy.locals.push(Local {
                    name: Name::new("built"),
                    ty: *t,
                    span,
                });
                (l, *t)
            })
            .collect();
        copy.params.splice(k..=k, fresh.iter().map(|(l, _)| *l));
        let mut body = copy
            .take_body()
            .or_ice("a function handed a list has a body");
        let index = program.funcs.push(copy);
        let mut inner = fresh.iter().copied();
        let inner_built = Built {
            g: built.g,
            acc: built.acc,
            args: built
                .args
                .iter()
                .map(|a| a.and_then(|_| inner.next()))
                .collect(),
            counted: None,
            count,
            span,
        };
        self.replace(program, index, &mut body, &[p], &inner_built);
        // The walk the body answers now answers a pair, and so does the copy.
        if count.is_some() {
            block_types(&mut body);
            program.funcs.get_mut(index).ret = body.ty;
        }
        program.funcs.get_mut(index).set_body(body);
        args.splice(
            k..=k,
            params
                .iter()
                .map(|(l, t)| Expr::new(ExprKind::Local(*l), *t, span)),
        );
        let ty = program.funcs.get(index).ret;
        (ExprKind::CallFunc { func: index, args }, ty)
    }

    /// Mints the copy of `built`'s builder that does `step` with its `acc` at
    /// `acc_ty`, in place of each push, and counts too if `built` says to,
    /// for a walk in function `i`; answers it, and the locals of `i` the step
    /// captured, which the copy takes before the count.
    fn copy(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        built: &Built,
        step: Step,
        acc_ty: Ty,
    ) -> (FuncIdx, Vec<(LocalId, Ty)>) {
        let (g, acc, count) = (built.g, built.acc, built.count);
        let mut f = program.funcs.get(g).clone();
        f.symbol = format!("{}$walk{}", f.symbol, program.funcs.len());
        let span = f.span;
        let list_ty = f.ret;
        let ret = count.map_or(acc_ty, |int| Ty::tuple([acc_ty, int]));
        f.ret = ret;
        let p = *f.params.get(acc).or_ice("a builder's list is a parameter");
        f.locals.get_mut(p).ty = acc_ty;
        // The step's own parameters and the locals it names, moved into the
        // copy's table; what it captured becomes parameters of the copy.
        let mut captured = Vec::new();
        let mut extra: Vec<(LocalId, Ty)> = Vec::new();
        let paste = match step {
            Step::Count(int) => Paste::Count(int),
            Step::Fold(mut e, ctx) => {
                let caller = &program.funcs.get(i).locals;
                let ctx_param = ctx.map(|t| {
                    let l = f.locals.push(Local {
                        name: Name::new("ctx"),
                        ty: t,
                        span,
                    });
                    (l, t)
                });
                extra.extend(ctx_param);
                match &mut e.kind {
                    ExprKind::Lambda {
                        params,
                        body,
                        captures,
                    } => {
                        let mut moved: Map<LocalId, LocalId> = Map::default();
                        let mut renumber = |l: &mut LocalId| {
                            *l = *moved
                                .entry(*l)
                                .or_insert_with(|| f.locals.push(caller.get(*l).clone()));
                        };
                        for c in captures.iter() {
                            let mut inner = *c;
                            renumber(&mut inner);
                            let ty = caller.get(*c).ty;
                            captured.push((*c, ty));
                            extra.push((inner, ty));
                        }
                        params.iter_mut().for_each(&mut renumber);
                        crate::compiler::middle::closures::each_local(body, &mut renumber);
                        Paste::Lambda {
                            params: params.clone(),
                            body: std::mem::replace(
                                body,
                                Box::new(Expr::new(ExprKind::Unit, Ty::UNIT, span)),
                            ),
                            ctx: ctx_param,
                        }
                    }
                    _ => Paste::Value(e, ctx_param),
                }
            }
        };
        f.params.extend(extra.iter().map(|(l, _)| *l));
        // A walk that also counts takes the count so far last.
        let count = count.map(|int| {
            let n = f.locals.push(Local {
                name: Name::new("count"),
                ty: int,
                span,
            });
            f.params.push(n);
            (n, int)
        });
        let mut body = f.take_body().or_ice("a builder has a body");
        let index = program.funcs.push(f);
        let site = Site {
            acc,
            p,
            acc_ty,
            extra,
            count,
            paste,
            span,
        };
        site.rewrite(&mut body);
        retype_tails(&mut body, list_ty, ret);
        if let Some((n, int)) = count {
            site.pair_tails(&mut body, n, int, ret);
        }
        program.funcs.get_mut(index).set_body(body);
        (index, captured)
    }
}

/// What a walk does with each element.
enum Step {
    /// Count them, as an `Int` of this type.
    Count(Ty),
    /// Fold with this step, handed a context of this type first if any.
    Fold(Expr, Option<Ty>),
}

/// What a copy writes in place of each push.
enum Paste {
    Count(Ty),
    /// A lambda's parameters and body, moved into the copy's table, and the
    /// copy's context parameter.
    Lambda {
        params: Vec<LocalId>,
        body: Box<Expr>,
        ctx: Option<(LocalId, Ty)>,
    },
    /// A function value to call, and the copy's context parameter.
    Value(Expr, Option<(LocalId, Ty)>),
}

/// A builder's copy under construction.
struct Site {
    acc: usize,
    /// The `acc` parameter.
    p: LocalId,
    acc_ty: Ty,
    /// The parameters the copy takes after `g`'s.
    extra: Vec<(LocalId, Ty)>,
    /// The count so far, if the copy also counts, which it takes last.
    count: Option<(LocalId, Ty)>,
    paste: Paste,
    span: Span,
}

impl Site {
    fn local(&self, l: LocalId, ty: Ty) -> Expr {
        Expr::new(ExprKind::Local(l), ty, self.span)
    }

    /// Each push becomes a step, and each jump back passes the copy's own
    /// extra parameters on.
    fn rewrite(&self, e: &mut Expr) {
        typed::children_mut(e, &mut |c| self.rewrite(c));
        let extra = || self.extra.iter().map(|(l, t)| self.local(*l, *t));
        match &mut e.kind {
            ExprKind::Continue { args, .. } => {
                let pushed = self.step_at(args);
                args.extend(extra());
                if let Some((n, int)) = self.count {
                    let mut c = self.local(n, int);
                    if pushed {
                        c = plus_one(c, int, self.span);
                    }
                    args.push(c);
                }
            }
            ExprKind::Local(l) if *l == self.p => e.ty = self.acc_ty,
            _ => {}
        }
    }

    /// Makes the push at `args[acc]` a step, answering whether there was one.
    fn step_at(&self, args: &mut [Expr]) -> bool {
        let slot = args.get_mut(self.acc).or_ice("a jump back passes the list");
        // A jump back that passes the list on as is has no push.
        let ExprKind::CallFunc { args: push, .. } = &mut slot.kind else {
            return false;
        };
        let element = push.pop().or_ice("a push has an element");
        let acc = self.local(self.p, self.acc_ty);
        let span = self.span;
        *slot = match &self.paste {
            Paste::Count(int) => {
                let kept = Stmt::Let {
                    pattern: Pattern {
                        kind: PatKind::Wild,
                        ty: element.ty,
                        span,
                    },
                    value: element,
                    span,
                };
                let sum = plus_one(acc, *int, span);
                Expr::new(
                    ExprKind::Block {
                        stmts: vec![kept],
                        tail: Some(Box::new(sum)),
                    },
                    *int,
                    span,
                )
            }
            Paste::Lambda { params, body, ctx } => {
                let mut values: Vec<Expr> = ctx.iter().map(|(c, t)| self.local(*c, *t)).collect();
                values.push(acc);
                values.push(element);
                let stmts = params
                    .iter()
                    .zip(values)
                    .map(|(p, v)| Stmt::Let {
                        pattern: Pattern {
                            kind: PatKind::Bind {
                                local: *p,
                                sub: None,
                            },
                            ty: v.ty,
                            span,
                        },
                        value: v,
                        span,
                    })
                    .collect();
                Expr::new(
                    ExprKind::Block {
                        stmts,
                        tail: Some(body.clone()),
                    },
                    self.acc_ty,
                    span,
                )
            }
            Paste::Value(f, ctx) => {
                let mut values: Vec<Expr> = ctx.iter().map(|(c, t)| self.local(*c, *t)).collect();
                values.push(acc);
                values.push(element);
                Expr::new(
                    ExprKind::CallValue {
                        callee: Box::new(f.clone()),
                        args: values,
                    },
                    self.acc_ty,
                    span,
                )
            }
        };
        true
    }

    /// Makes each answer of the accumulator in `e`'s tail positions a pair of
    /// it and the count `n`, of type `pair`.
    fn pair_tails(&self, e: &mut Expr, n: LocalId, int: Ty, pair: Ty) {
        match &mut e.kind {
            ExprKind::Local(l) if *l == self.p => {
                let acc = std::mem::replace(e, Expr::new(ExprKind::Unit, Ty::UNIT, self.span));
                *e = Expr::new(
                    ExprKind::Tuple(vec![acc, self.local(n, int)]),
                    pair,
                    self.span,
                );
            }
            ExprKind::Block { tail: Some(t), .. } => self.pair_tails(t, n, int, pair),
            ExprKind::If { then, else_, .. } => {
                self.pair_tails(then, n, int, pair);
                self.pair_tails(else_, n, int, pair);
            }
            ExprKind::Match { arms, .. } => {
                for a in arms {
                    self.pair_tails(&mut a.body, n, int, pair);
                }
            }
            ExprKind::Loop { entries } => {
                for en in entries {
                    self.pair_tails(en, n, int, pair);
                }
            }
            _ => {}
        }
    }
}

/// `e + 1`, of `Int` type `int`.
fn plus_one(e: Expr, int: Ty, span: Span) -> Expr {
    let one = Expr::new(ExprKind::Int(Magnitude::new(1), false), int, span);
    Expr::new(
        ExprKind::Prim {
            op: PrimOp::Add,
            prim: Prim::I64,
            args: Box::new([e, one]),
        },
        int,
        span,
    )
}

/// Element `k` of the pair `e`, of type `ty`.
fn tuple_index(e: Expr, k: usize, ty: Ty) -> Expr {
    let span = e.span;
    Expr::new(
        ExprKind::TupleIndex {
            base: Box::new(e),
            index: FieldId::declared(k),
        },
        ty,
        span,
    )
}

/// Gives each block on `e`'s tail path its tail's type.
fn block_types(e: &mut Expr) {
    if let ExprKind::Block { tail: Some(t), .. } = &mut e.kind {
        block_types(t);
        e.ty = t.ty;
    }
}

/// Whether `body`'s tail, through blocks, is the one walk of `p`.
fn answers_walk(ops: &Dense<FuncIdx, Option<Op>>, body: &Expr, p: LocalId) -> bool {
    match &body.kind {
        ExprKind::Block { tail: Some(t), .. } => answers_walk(ops, t, p),
        ExprKind::CallFunc { func, args } => {
            ops.get(*func).is_some() && args.first().is_some_and(|a| local(a) == Some(p))
        }
        _ => false,
    }
}

/// Whether `e` is a call handed one of `xs`.
fn reads_list(e: &Expr, xs: &[LocalId]) -> bool {
    matches!(&e.kind, ExprKind::CallFunc { args, .. } if args.iter().any(|a| is_name(a, xs)))
}

/// The function, the list's position and the operands, if `e` is a read of
/// one of `xs` other than a `length`.
fn host_of<'e>(
    ops: &Dense<FuncIdx, Option<Op>>,
    e: &'e Expr,
    xs: &[LocalId],
) -> Option<(FuncIdx, usize, &'e [Expr])> {
    match &e.kind {
        ExprKind::CallFunc { func, args } => {
            host_at(ops, *func, args, xs).map(|k| (*func, k, args.as_slice()))
        }
        _ => None,
    }
}

/// The position of the list, if `func(args)` reads one of `xs` other than
/// by `length`.
fn host_at(
    ops: &Dense<FuncIdx, Option<Op>>,
    func: FuncIdx,
    args: &[Expr],
    xs: &[LocalId],
) -> Option<usize> {
    let k = args.iter().position(|a| is_name(a, xs))?;
    (*ops.get(func) != Some(Op::Length)).then_some(k)
}

/// Takes the one read of `xs` other than a `length` out of the statements
/// after `stmts[s]` and `tail`, leaving the first of the pair `l` will hold
/// in its place, a pair of its result and an `int`. Answers its function, the
/// list's position, its operands and its type.
fn take_host(
    ops: &Dense<FuncIdx, Option<Op>>,
    stmts: &mut [Stmt],
    tail: &mut Option<Box<Expr>>,
    s: usize,
    xs: &[LocalId],
    l: LocalId,
    int: Ty,
) -> Option<(FuncIdx, usize, Vec<Expr>, Ty)> {
    fn find(
        ops: &Dense<FuncIdx, Option<Op>>,
        e: &mut Expr,
        xs: &[LocalId],
        l: LocalId,
        int: Ty,
        out: &mut Option<(FuncIdx, usize, Vec<Expr>, Ty)>,
    ) {
        if out.is_some() {
            return;
        }
        if let ExprKind::CallFunc { func, args } = &mut e.kind {
            if let Some(k) = host_at(ops, *func, args, xs) {
                let (func, args, ty) = (*func, std::mem::take(args), e.ty);
                let walked = Expr::new(ExprKind::Local(l), Ty::tuple([ty, int]), e.span);
                *e = tuple_index(walked, 0, ty);
                *out = Some((func, k, args, ty));
                return;
            }
        }
        typed::children_mut(e, &mut |c| find(ops, c, xs, l, int, out));
    }
    let mut out = None;
    for st in stmts.iter_mut().skip(s.saturating_add(1)) {
        each_stmt_expr_mut(st, &mut |e| find(ops, e, xs, l, int, &mut out));
    }
    if let Some(t) = tail.as_deref_mut() {
        find(ops, t, xs, l, int, &mut out);
    }
    out
}

/// Whether the operands `args` of a call, but the list at `k`, read neither
/// one of `xs` nor a local in `later` bound outside them.
fn operands_free(args: &[Expr], k: usize, later: &[LocalId], xs: &[LocalId]) -> bool {
    args.iter().enumerate().all(|(j, a)| {
        if j == k {
            return true;
        }
        let mut own = Vec::new();
        binds(a, &mut own);
        let outer = |l: &LocalId| own.contains(l) || !later.contains(l) && !xs.contains(l);
        let mut ok = true;
        typed::walk(a, &mut |c| match &c.kind {
            ExprKind::Local(l) => ok &= outer(l),
            ExprKind::Lambda { captures, .. } => ok &= captures.iter().all(outer),
            _ => {}
        });
        ok
    })
}

/// Adds to `out` each local `e` binds: in a `let`, a `match` arm or a
/// lambda's parameters.
fn binds(e: &Expr, out: &mut Vec<LocalId>) {
    typed::walk(e, &mut |c| match &c.kind {
        ExprKind::Block { stmts, .. } => {
            for st in stmts {
                if let Stmt::Let { pattern, .. } = st {
                    pattern.binds(out);
                }
            }
        }
        ExprKind::Match { arms, .. } => arms.iter().for_each(|a| a.pattern.binds(out)),
        ExprKind::Lambda { params, .. } => out.extend(params.iter().copied()),
        _ => {}
    });
}

/// Gives each expression in `e`'s tail positions that had the list's type
/// the accumulator's.
fn retype_tails(e: &mut Expr, list_ty: Ty, acc_ty: Ty) {
    if e.ty == list_ty {
        e.ty = acc_ty;
    }
    match &mut e.kind {
        ExprKind::Block { tail: Some(t), .. } => retype_tails(t, list_ty, acc_ty),
        ExprKind::If { then, else_, .. } => {
            retype_tails(then, list_ty, acc_ty);
            retype_tails(else_, list_ty, acc_ty);
        }
        ExprKind::Match { arms, .. } => {
            for a in arms {
                retype_tails(&mut a.body, list_ty, acc_ty);
            }
        }
        ExprKind::Loop { entries } => {
            for en in entries {
                retype_tails(en, list_ty, acc_ty);
            }
        }
        _ => {}
    }
}

/// Hands `f` each expression in `e`'s tail positions.
fn tails(e: &Expr, f: &mut impl FnMut(&Expr)) {
    match &e.kind {
        ExprKind::Block { tail: Some(t), .. } => tails(t, f),
        ExprKind::If { then, else_, .. } => {
            tails(then, f);
            tails(else_, f);
        }
        ExprKind::Match { arms, .. } => arms.iter().for_each(|a| tails(&a.body, f)),
        ExprKind::Loop { entries } => entries.iter().for_each(|en| tails(en, f)),
        _ => f(e),
    }
}

/// The call `value` is, or the call a block answers.
fn call_of(value: &Expr) -> Option<&Expr> {
    match &value.kind {
        ExprKind::CallFunc { .. } => Some(value),
        ExprKind::Block { tail: Some(t), .. } => {
            matches!(t.kind, ExprKind::CallFunc { .. }).then_some(&**t)
        }
        _ => None,
    }
}

/// The value and span of `st`, if it is a `let`.
fn let_mut(st: Option<&mut Stmt>) -> Option<(&mut Expr, Span)> {
    match st? {
        Stmt::Let { value, span, .. } => Some((value, *span)),
        Stmt::Expr(_) => None,
    }
}

/// The arguments of `e`, if it is a call of a function.
fn args_mut(e: &mut Expr) -> Option<&mut Vec<Expr>> {
    match &mut e.kind {
        ExprKind::CallFunc { args, .. } => Some(args),
        _ => None,
    }
}

fn call_of_mut(value: &mut Expr) -> Option<&mut Expr> {
    if matches!(value.kind, ExprKind::CallFunc { .. }) {
        return Some(value);
    }
    match &mut value.kind {
        ExprKind::Block { tail: Some(t), .. } => Some(&mut **t),
        _ => None,
    }
}

/// Whether evaluating `e` surely reaches a call `hit` picks, unless
/// something aborts first.
fn surely_reads(e: &Expr, hit: &impl Fn(&Expr) -> bool) -> bool {
    let mut kids = Vec::new();
    match &e.kind {
        ExprKind::If { cond: first, .. }
        | ExprKind::Match {
            scrutinee: first, ..
        }
        | ExprKind::And { lhs: first, .. }
        | ExprKind::Or { lhs: first, .. } => kids.push(&**first),
        ExprKind::Lambda { .. } | ExprKind::Loop { .. } => return false,
        ExprKind::CallFunc { args, .. } if hit(e) => {
            for a in args {
                if surely_reads(a, hit) {
                    return true;
                }
                if escapes_early(a) {
                    return false;
                }
            }
            return true;
        }
        _ => typed::children(e, &mut |c| kids.push(c)),
    }
    for c in kids {
        if surely_reads(c, hit) {
            return true;
        }
        if escapes_early(c) {
            return false;
        }
    }
    false
}

/// Whether `e` holds a `?`, which may answer before what follows runs.
fn escapes_early(e: &Expr) -> bool {
    let mut found = false;
    typed::walk(e, &mut |c| found |= matches!(c.kind, ExprKind::Try { .. }));
    found
}

/// Whether `e` reads one of `names`.
fn is_name(e: &Expr, names: &[LocalId]) -> bool {
    local(e).is_some_and(|l| names.contains(&l))
}

/// Whether `st` only gives one of `names` another of them.
fn is_alias(st: &Stmt, names: &[LocalId]) -> bool {
    alias_of(st, names).is_some()
}

/// The local `st` binds to one of `names`, if it does that.
fn alias_of(st: &Stmt, names: &[LocalId]) -> Option<LocalId> {
    match st {
        Stmt::Let { pattern, value, .. } if is_name(value, names) => match pattern.kind {
            PatKind::Bind { local, sub: None } => Some(local),
            _ => None,
        },
        _ => None,
    }
}

/// Adds to `names` each local a `let` in `e` binds to one of them.
fn aliases(e: &Expr, names: &mut Vec<LocalId>) {
    typed::walk(e, &mut |c| {
        if let ExprKind::Block { stmts, .. } = &c.kind {
            for st in stmts {
                if let Some(y) = alias_of(st, names) {
                    names.push(y);
                }
            }
        }
    });
}

/// The local `e` reads, if it is a read of one.
fn local(e: &Expr) -> Option<LocalId> {
    match e.kind {
        ExprKind::Local(l) => Some(l),
        _ => None,
    }
}

/// Hands `f` the expression a statement holds.
fn each_stmt_expr(s: &Stmt, f: &mut impl FnMut(&Expr)) {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => f(value),
    }
}

fn each_stmt_expr_mut(s: &mut Stmt, f: &mut impl FnMut(&mut Expr)) {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => f(value),
    }
}
