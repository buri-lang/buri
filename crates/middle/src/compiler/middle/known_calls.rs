//! A call through a function value whose function is known, made a direct
//! call.
//!
//! `let pick = fn(k) => xs[k]; pick(i) + pick(j)` builds a closure, and every
//! call of it goes through the closure's thunk. The thunk takes every argument
//! owned, because a code pointer's callers cannot know the callee's
//! convention, and releases the ones the lambda only borrows. So each call
//! costs a count and a release per counted argument, and each round costs the
//! environment's block, for a value nothing but calls.
//!
//! A name bound to a closure or a function reference, and read only as the
//! callee of a call, is never a value anybody holds. So each of its calls
//! becomes a `CallFunc` and the `let` goes. A call whose callee is written as
//! the closure or reference itself becomes one too.
//!
//! A lifted lambda takes its environment as a tuple, first. Once every
//! reference to it is a direct call, it takes the captured values as
//! parameters of their own instead: the prologue that read them out of the
//! tuple goes, and `middle::rc` infers each one's convention like any other
//! parameter's. A capture the lambda only reads is then borrowed, and the call
//! builds nothing.
//!
//! A lambda a `core/list` loop calls as its step is unpacked the same way.
//! `xs.map(ctx, fn(x) => x + k)` hands the loop a closure, and the loop
//! calls it once an element. Written into the step's place — where a name
//! bound to it was the only read — the closure tells lowering which function
//! the loop calls, so the loop calls it directly with the captures, and builds
//! neither the closure nor its environment (`lower/lists.rs`).
//!
//! **The native branch only**, right after `closures`, which is what makes a
//! lambda a function a call can name. JavaScript calls a lambda directly
//! already.

use crate::compiler::middle::lower;
use crate::compiler::middle::monomorphize::{FuncKind, Program};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Stmt};
use crate::compiler::semantics::types::{FuncIdx, LocalId};
use crate::hash::Map;

/// `calls_value` and `steps` are `closures::run`'s answer. A function it
/// doesn't mark neither calls through a function value nor hands a loop a
/// name as its step, so there is nothing here to make direct. Each lambda in
/// `steps` is a loop's step, and is unpacked whether or not a body is walked.
pub fn run(program: &mut Program, calls_value: &[bool], steps: Vec<FuncIdx>) {
    let mut unpack = steps;
    if calls_value.contains(&true) {
        walk(program, calls_value, &mut unpack);
    }
    self::unpack(program, unpack);
}

/// Makes the calls in each body `calls_value` marks direct, and adds each
/// lambda that became a direct call's to `unpack`.
fn walk(program: &mut Program, calls_value: &[bool], unpack: &mut Vec<FuncIdx>) {
    // Where each `core/list` loop takes its step.
    let slots: Dense<FuncIdx, Option<usize>> = program.funcs.map(|f| match &f.kind {
        FuncKind::Intrinsic(key) => lower::step_at(key),
        _ => None,
    });
    // Only a function with a body calls anything, so `closures` marks no
    // other.
    let bodies = (program.funcs.iter_mut().zip(calls_value))
        .filter(|(_, calls)| **calls)
        .filter_map(|(f, _)| f.body_mut());
    for body in bodies {
        crate::profile::work(crate::profile::Work::BodiesWalkedForKnownCalls, 1);
        let Some(known) = known_names(body, &slots) else {
            continue;
        };
        rewrite(body, &known, &slots, unpack);
    }
}

/// Unpacks each lambda `unpack` names: its environment's values become its
/// leading parameters.
///
/// Every closure and reference can be called directly: `closures` names each
/// lifted lambda exactly once, where it was written, and its prologue binds
/// every capture in order. So a lifted lambda whose one reference became a
/// direct call is reached by nothing else, and its parameters are this pass's
/// to change.
fn unpack(program: &mut Program, mut unpack: Vec<FuncIdx>) {
    unpack.retain(|g| program.funcs.get(*g).env);
    unpack.sort_unstable();
    unpack.dedup();
    for g in unpack {
        let f = program.funcs.get_mut(g);
        let env = f.params.remove(0);
        let captured = f
            .body_mut()
            .map(|b| take_prologue(b, env))
            .unwrap_or_default();
        f.params.splice(0..0, captured);
        f.env = false;
    }
}

/// Takes the leading statements of a lifted lambda's body that bind a capture
/// out of `env`, and returns the captures they bound.
fn take_prologue(body: &mut Expr, env: LocalId) -> Vec<LocalId> {
    let ExprKind::Block { stmts, .. } = &mut body.kind else {
        return Vec::new();
    };
    let n = stmts
        .iter()
        .take_while(|s| match s {
            Stmt::Let { value, .. } => {
                bound(s).is_some()
                    && matches!(&value.kind, ExprKind::TupleIndex { base, .. }
                        if matches!(base.kind, ExprKind::Local(l) if l == env))
            }
            Stmt::Expr(_) => false,
        })
        .count();
    stmts.drain(..n).filter_map(|s| bound(&s)).collect()
}

fn bound(s: &Stmt) -> Option<LocalId> {
    match s {
        Stmt::Let {
            pattern:
                typed::Pattern {
                    kind: PatKind::Bind { local, sub: None },
                    ..
                },
            ..
        } => Some(*local),
        _ => None,
    }
}

/// The function a closure or reference names, with its environment's values.
fn known_value(value: &Expr) -> Option<(FuncIdx, Vec<Expr>)> {
    match &value.kind {
        ExprKind::FuncRef(g) => Some((*g, Vec::new())),
        ExprKind::Closure { func, env } => Some((*func, env.clone())),
        _ => None,
    }
}

/// The step of a call of a `core/list` loop, if `e` is one. A `deriveArray*`
/// call `middle::derives` wrote is an `Intrinsic` handed a function by name,
/// which lowering calls directly already.
fn step_of<'e>(e: &'e Expr, slots: &Dense<FuncIdx, Option<usize>>) -> Option<&'e Expr> {
    match &e.kind {
        ExprKind::CallFunc { func, args } => args.get((*slots.get(*func))?),
        _ => None,
    }
}

/// Every name in `body` bound to a closure or reference and read only as a
/// callee or a list loop's step, or `None` when the body calls through no
/// function value and hands no loop a step it could call directly.
fn known_names(
    body: &Expr,
    slots: &Dense<FuncIdx, Option<usize>>,
) -> Option<Map<LocalId, (FuncIdx, Vec<Expr>)>> {
    let mut known: Map<LocalId, (FuncIdx, Vec<Expr>)> = Map::default();
    let mut any = false;
    typed::walk(body, &mut |e| match &e.kind {
        ExprKind::Block { stmts, .. } => {
            for s in stmts {
                if let (Some(l), Stmt::Let { value, .. }) = (bound(s), s) {
                    if let Some(k) = known_value(value) {
                        known.insert(l, k);
                    }
                }
            }
        }
        ExprKind::CallValue { .. } => any = true,
        _ => {
            any |= step_of(e, slots).is_some_and(|s| {
                matches!(
                    s.kind,
                    ExprKind::Local(_) | ExprKind::Closure { .. } | ExprKind::FuncRef(_)
                )
            });
        }
    });
    if !any {
        return None;
    }
    if known.is_empty() {
        return Some(known);
    }
    // Every read of a name, against its reads as a callee: `walk` reaches a
    // callee as a child too, so a name read only as one has as many of each.
    let mut reads: Map<LocalId, (usize, usize)> = Map::default();
    typed::walk(body, &mut |e| match &e.kind {
        ExprKind::Local(l) if known.contains_key(l) => {
            let r = reads.entry(*l).or_default();
            r.0 = r.0.saturating_add(1);
        }
        ExprKind::CallValue { callee, .. } => {
            if let ExprKind::Local(l) = callee.kind {
                if known.contains_key(&l) {
                    let r = reads.entry(l).or_default();
                    r.1 = r.1.saturating_add(1);
                }
            }
        }
        _ => {
            if let Some(ExprKind::Local(l)) = step_of(e, slots).map(|s| &s.kind) {
                if known.contains_key(l) {
                    let r = reads.entry(*l).or_default();
                    r.1 = r.1.saturating_add(1);
                }
            }
        }
    });
    known.retain(|l, _| reads.get(l).is_some_and(|(all, calls)| all == calls));
    Some(known)
}

/// Makes every call of a known function direct, writes each known step into
/// its loop's call, and drops the `let`s that named one.
fn rewrite(
    e: &mut Expr,
    known: &Map<LocalId, (FuncIdx, Vec<Expr>)>,
    slots: &Dense<FuncIdx, Option<usize>>,
    out: &mut Vec<FuncIdx>,
) {
    typed::children_mut(e, &mut |c| rewrite(c, known, slots, out));
    let step = match &mut e.kind {
        ExprKind::CallFunc { func, args } => slots.get(*func).and_then(|s| args.get_mut(s)),
        _ => None,
    };
    if let Some(step) = step {
        let known = match &step.kind {
            ExprKind::Local(l) => known.get(l),
            _ => None,
        };
        if let Some((func, env)) = known {
            step.kind = if env.is_empty() {
                ExprKind::FuncRef(*func)
            } else {
                ExprKind::Closure {
                    func: *func,
                    env: env.clone(),
                }
            };
        }
        // A lifted lambda is named once, where it was written, so a step
        // that names one is its only reference. `unpack` keeps only those.
        if let ExprKind::Closure { func, .. } | ExprKind::FuncRef(func) = &step.kind {
            out.push(*func);
        }
    }
    match &mut e.kind {
        ExprKind::CallValue { callee, args } => {
            let target = match &callee.kind {
                ExprKind::Local(l) => known.get(l).cloned(),
                _ => known_value(callee),
            };
            if let Some((func, mut all)) = target {
                all.append(args);
                out.push(func);
                e.kind = ExprKind::CallFunc { func, args: all };
            }
        }
        ExprKind::Block { stmts, .. } if !known.is_empty() => {
            stmts.retain(|s| !bound(s).is_some_and(|l| known.contains_key(&l)));
        }
        _ => {}
    }
}
