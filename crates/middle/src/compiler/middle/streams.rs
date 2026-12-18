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
//! arguments instead. Each read then calls a copy of `g` that does what it
//! did, and a function handed the list is called as a copy that takes those
//! arguments. The list is never built; each copy walks again what `g` walked.
//!
//! That is only invisible when nothing in between can be seen. The walks run
//! later, and once a read, so no expression from the `let` to the last read
//! may have a type that hands over an effect, an allocator's aside (SPEC
//! 10.2), and neither may a parameter of `g` or of a function handed the list.
//! Then nothing can act on the world in between, and the walks, which can't
//! either, answer the same each time.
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
use crate::compiler::semantics::types::{FuncIdx, LocalId, Prim, Ty, TyKind};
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
    /// Each function and parameter asked about, and whether every read of the
    /// parameter is the list of a walk.
    handed: Map<(FuncIdx, usize), bool>,
}

/// One read of the list: where it is, by the path of child indices from the
/// statement that holds it, is found again by walking.
enum Read {
    /// The list of `length`, `fold` or `foldCtx`.
    Walk,
    /// An argument to a function whose parameter is only walked.
    Handed,
}

/// A builder call a `let` binds, and what replaces its list.
struct Built {
    g: FuncIdx,
    acc: usize,
    /// The locals the builder's other arguments are bound to, by position;
    /// `None` at `acc`.
    args: Vec<Option<(LocalId, Ty)>>,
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
        if g == i {
            return s.saturating_add(1);
        }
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
        for (k, st) in stmts.iter().enumerate().skip(s.saturating_add(1)) {
            if is_alias(st, xs) {
                continue;
            }
            let mut reads = 0usize;
            each_stmt_expr(st, &mut |e| {
                ok &= self.reads(program, e, xs, false, &mut reads)
            });
            if reads > 0 {
                last = Some(k);
            }
        }
        let mut in_tail = 0usize;
        if let Some(t) = tail.as_deref() {
            ok &= self.reads(program, t, xs, false, &mut in_tail);
        }
        if !ok || (last.is_none() && in_tail == 0) {
            return s.saturating_add(1);
        }
        // A read surely runs, so whatever building would have stopped at,
        // the first walk still stops at, before anything can be seen.
        let mut sure = false;
        for st in stmts.iter().skip(s.saturating_add(1)) {
            let mut escapes = false;
            each_stmt_expr(st, &mut |e| {
                sure = surely_reads(e, xs);
                escapes = escapes_early(e);
            });
            if sure || escapes {
                break;
            }
        }
        if !sure && !tail.as_deref().is_some_and(|t| surely_reads(t, xs)) {
            return s.saturating_add(1);
        }
        // Nothing from the `let` to the last read hands over an effect.
        let end = if in_tail > 0 {
            stmts.len()
        } else {
            last.map_or(s, |l| l.saturating_add(1))
        };
        let mut quiet = true;
        for st in stmts.iter().take(end).skip(s) {
            each_stmt_expr(st, &mut |e| quiet &= self.quiet(e));
        }
        if in_tail > 0 {
            quiet &= tail.as_deref().is_none_or(|t| self.quiet(t));
        }
        if !quiet {
            return s.saturating_add(1);
        }

        // Bind the builder's other arguments, in order, where the `let` was.
        let (value, span) = let_mut(stmts.get_mut(s)).or_ice("the list's `let` is where it was");
        // A call the inliner pasted is a block of its arguments' `let`s and
        // the call, whose statements go first.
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
        let built = Built {
            g,
            acc,
            args: bound,
            span,
        };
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
        n: &mut usize,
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
                            Some(_) => *n = n.saturating_add(1),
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
            (Some(Op::Length | Op::Fold | Op::FoldCtx), 0) => Some(Read::Walk),
            (Some(_), _) => None,
            (None, _) => self.walked_only(program, func, k).then_some(Read::Handed),
        }
    }

    /// Whether every read of `f`'s parameter `k` is the list of a walk, and
    /// none of `f`'s parameters hands over an effect.
    fn walked_only(&mut self, program: &Program, f: FuncIdx, k: usize) -> bool {
        if let Some(known) = self.handed.get(&(f, k)) {
            return *known;
        }
        let func = program.funcs.get(f);
        let answer = func.body().is_some_and(|body| {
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
            quiet
                && !captured
                && walks > 0
                && walks == all
                && p.is_some_and(|p| surely_reads(body, &[p]))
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
                let call = match self.ops.get(func) {
                    Some(_) => {
                        self.walk_call(program, i, std::mem::take(args), built, e.ty, e.span)
                    }
                    None => self.handed_call(program, func, k, std::mem::take(args), built),
                };
                e.kind = call;
                typed::children_mut(e, &mut |c| self.replace(program, i, c, xs, built));
                return;
            }
        }
        typed::children_mut(e, &mut |c| self.replace(program, i, c, xs, built));
    }

    /// The call of a copy of the builder that does the walk `walk(xs, ..)`
    /// is, in function `i`, whose `rest` operands follow the list.
    fn walk_call(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        walk: Vec<Expr>,
        built: &Built,
        ty: Ty,
        span: Span,
    ) -> ExprKind {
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
        let (copy, captured) = self.copy(program, i, built.g, built.acc, step, init.ty);
        *args
            .get_mut(built.acc)
            .or_ice("a builder's list is an argument") = init;
        args.append(&mut more);
        args.extend(
            captured
                .into_iter()
                .map(|(l, t)| Expr::new(ExprKind::Local(l), t, span)),
        );
        ExprKind::CallFunc { func: copy, args }
    }

    /// The call of `f`'s copy that takes the builder's arguments where `f`
    /// took the list, at `k`.
    fn handed_call(
        &mut self,
        program: &mut Program,
        f: FuncIdx,
        k: usize,
        mut args: Vec<Expr>,
        built: &Built,
    ) -> ExprKind {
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
            span,
        };
        self.replace(program, index, &mut body, &[p], &inner_built);
        program.funcs.get_mut(index).set_body(body);
        args.splice(
            k..=k,
            params
                .iter()
                .map(|(l, t)| Expr::new(ExprKind::Local(*l), *t, span)),
        );
        ExprKind::CallFunc { func: index, args }
    }

    /// Mints the copy of builder `g` that does `step` with its `acc` at
    /// `acc_ty`, in place of each push, for a walk in function `i`; answers
    /// it, and the locals of `i` the step captured, which the copy takes last.
    fn copy(
        &mut self,
        program: &mut Program,
        i: FuncIdx,
        g: FuncIdx,
        acc: usize,
        step: Step,
        acc_ty: Ty,
    ) -> (FuncIdx, Vec<(LocalId, Ty)>) {
        let mut f = program.funcs.get(g).clone();
        f.symbol = format!("{}$walk{}", f.symbol, program.funcs.len());
        let span = f.span;
        let list_ty = f.ret;
        f.ret = acc_ty;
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
        let mut body = f.take_body().or_ice("a builder has a body");
        let index = program.funcs.push(f);
        let site = Site {
            acc,
            p,
            acc_ty,
            extra,
            paste,
            span,
        };
        site.rewrite(&mut body);
        retype_tails(&mut body, list_ty, acc_ty);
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
                self.step_at(args);
                args.extend(extra());
            }
            ExprKind::Local(l) if *l == self.p => e.ty = self.acc_ty,
            _ => {}
        }
    }

    /// Makes the push at `args[acc]` a step.
    fn step_at(&self, args: &mut [Expr]) {
        let slot = args.get_mut(self.acc).or_ice("a jump back passes the list");
        // A jump back that passes the list on as is has no push.
        let ExprKind::CallFunc { args: push, .. } = &mut slot.kind else {
            return;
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
                let one = Expr::new(ExprKind::Int(Magnitude::new(1), false), *int, span);
                let sum = Expr::new(
                    ExprKind::Prim {
                        op: PrimOp::Add,
                        prim: Prim::I64,
                        args: Box::new([acc, one]),
                    },
                    *int,
                    span,
                );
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
    }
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

/// The call `value` is, or the call a block of `let`s answers.
fn call_of(value: &Expr) -> Option<&Expr> {
    match &value.kind {
        ExprKind::CallFunc { .. } => Some(value),
        ExprKind::Block { tail: Some(t), .. } => matches!(t.kind, ExprKind::CallFunc { .. })
            .then_some(&**t)
            .filter(|_| matches!(&value.kind, ExprKind::Block { stmts, .. } if stmts.iter().all(|s| matches!(s, Stmt::Let { .. })))),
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

/// Whether evaluating `e` surely reaches a call handed `xs`, unless
/// something aborts first.
fn surely_reads(e: &Expr, xs: &[LocalId]) -> bool {
    let mut kids = Vec::new();
    match &e.kind {
        ExprKind::If { cond: first, .. }
        | ExprKind::Match {
            scrutinee: first, ..
        }
        | ExprKind::And { lhs: first, .. }
        | ExprKind::Or { lhs: first, .. } => kids.push(&**first),
        ExprKind::Lambda { .. } | ExprKind::Loop { .. } => return false,
        ExprKind::CallFunc { args, .. } if args.iter().any(|a| is_name(a, xs)) => {
            for a in args {
                if is_name(a, xs) {
                    return true;
                }
                if surely_reads(a, xs) {
                    return true;
                }
                if escapes_early(a) {
                    return false;
                }
            }
        }
        _ => typed::children(e, &mut |c| kids.push(c)),
    }
    for c in kids {
        if surely_reads(c, xs) {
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
