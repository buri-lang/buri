//! A function-valued parameter that only ever holds one top-level function,
//! called directly instead of through the value.
//!
//! `sortWith(list, compare)` hands `compare` down a recursion that calls it
//! once an element. Each of those calls goes through the function value: an
//! indirect call the code generator can neither inline nor see the cost of.
//! [`super::known_calls`] makes a call direct where the function is known in
//! the same body; a parameter's is only known at its callers.
//!
//! So a call `g(.., f, ..)` that passes the top-level function `f` calls a copy
//! of `g` that reads `f` wherever `g` read the parameter. Then `known_calls`
//! makes the copy's calls through it direct, and the copy's own calls that
//! pass it on are copies' callers in turn, down to the one that calls it.
//! A name a `let` binds to the function counts as the function: a call the
//! inliner copied in binds each of its arguments so.
//!
//! The copy keeps the parameter, and its callers keep passing `f` there, so
//! nothing about a call changes but which function it names. It is only the
//! same program when the parameter holds `f` all the way through the copy:
//! every jump back passes it on in place, and no lambda captures it.
//!
//! # Where it runs
//!
//! In [`super::derive`], like [`super::ranges`] and for the same reason: it
//! reads one function and changes another. In release builds only: a copy is
//! a body more to lower.

use crate::compiler::middle::monomorphize::Program;
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Stmt};
use crate::compiler::semantics::types::{FuncIdx, LocalId};
use crate::diagnostics::Invariant as _;
use crate::hash::Map;

/// One copy: function `g` with its parameter `at` holding the function `f`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Want {
    g: FuncIdx,
    at: usize,
    f: FuncIdx,
}

/// Makes the copies, and points each call that passes a function where a
/// copy reads it at the copy.
pub fn run(program: &mut Program) {
    // `None` for a want whose function doesn't qualify.
    let mut made: Vec<(Want, Option<FuncIdx>)> = Vec::new();
    let mut scan: Vec<FuncIdx> = program.funcs.ids().collect();
    loop {
        // What the scanned bodies want, and the bodies that pass a function.
        let mut wants: Vec<Want> = Vec::new();
        let mut callers: Vec<FuncIdx> = Vec::new();
        for &i in &scan {
            let Some(body) = program.funcs.get(i).body() else {
                continue;
            };
            let mut known = Map::default();
            let mut passes = false;
            // Before the statements it holds, a block's `let`s are known.
            typed::walk(body, &mut |e| match &e.kind {
                ExprKind::Block { stmts, .. } => learn(stmts, &mut known),
                ExprKind::CallFunc { func, args } => {
                    for (at, a) in args.iter().enumerate() {
                        let Some(f) = passed(a, &known) else { continue };
                        passes = true;
                        let want = Want { g: *func, at, f };
                        let seen = made.iter().any(|(w, _)| *w == want);
                        if !seen && !wants.contains(&want) {
                            wants.push(want);
                        }
                    }
                }
                _ => {}
            });
            if passes {
                callers.push(i);
            }
        }
        if wants.is_empty() {
            return;
        }
        let mut copies = Vec::new();
        for want in wants {
            let copy = qualifies(program, want).map(|p| copy(program, want, &p, &made));
            copies.extend(copy);
            made.push((want, copy));
        }
        // The calls to point at a copy are in the bodies that pass a function,
        // and in the copies, which call themselves through the function they
        // copy. A call pointed at one may pass the copy another function, so
        // the bodies it changed are scanned again, with the copies.
        // A copy is made this round, so no scanned body is one.
        callers.extend(copies.iter().copied());
        let mut next = Vec::new();
        for i in callers {
            let mut body = (program.funcs.get_mut(i).take_body())
                .or_ice("a body that passes a function, or a copy of one");
            let known = known(&body);
            if redirect(&mut body, &known, &made) || copies.contains(&i) {
                next.push(i);
            }
            program.funcs.get_mut(i).set_body(body);
        }
        scan = next;
    }
}

/// The local a `let` binds by name alone, and the value it binds.
fn named(s: &Stmt) -> Option<(LocalId, &Expr)> {
    match s {
        Stmt::Let {
            pattern:
                typed::Pattern {
                    kind: PatKind::Bind { local, sub: None },
                    ..
                },
            value,
            ..
        } => Some((*local, value)),
        _ => None,
    }
}

/// Every local in `body` a `let` binds to a named function, directly or
/// through another such local. A call the inliner copied in binds each
/// argument so.
fn known(body: &Expr) -> Map<LocalId, FuncIdx> {
    let mut known = Map::default();
    typed::walk(body, &mut |e| {
        if let ExprKind::Block { stmts, .. } = &e.kind {
            learn(stmts, &mut known);
        }
    });
    known
}

/// Adds the locals `stmts` bind to a named function to `known`.
fn learn(stmts: &[Stmt], known: &mut Map<LocalId, FuncIdx>) {
    for (l, value) in stmts.iter().filter_map(named) {
        if let Some(f) = passed(value, known) {
            known.insert(l, f);
        }
    }
}

/// The named function `a` is, read or through a local in `known`.
fn passed(a: &Expr, known: &Map<LocalId, FuncIdx>) -> Option<FuncIdx> {
    match a.kind {
        ExprKind::FuncRef(f) => Some(f),
        ExprKind::Local(l) => known.get(&l).copied(),
        _ => None,
    }
}

/// `p`, and every local in `body` a `let` binds to it, directly or through
/// another such local.
fn aliases(body: &Expr, p: LocalId) -> Vec<LocalId> {
    let mut all = vec![p];
    typed::walk(body, &mut |e| {
        if let ExprKind::Block { stmts, .. } = &e.kind {
            for (l, value) in stmts.iter().filter_map(named) {
                if matches!(value.kind, ExprKind::Local(a) if all.contains(&a)) {
                    all.push(l);
                }
            }
        }
    });
    all
}

/// Whether `want.g`'s parameter `want.at` holds the function `want.f` all
/// through its body and is read at all: each read of it, or of a name a `let`
/// gives it, is a call through it, an argument of a call or another such
/// `let`; every jump back passes it on in place, it jumps to no other
/// function, and no lambda captures it. It and its names, where it does.
#[expect(
    clippy::indexing_slicing,
    reason = "`want.at` is an argument of a call to `g`, which has as many parameters, as each of its jumps back has arguments"
)]
fn qualifies(program: &Program, want: Want) -> Option<Vec<LocalId>> {
    let g = program.funcs.get(want.g);
    let body = g.body()?;
    let all = aliases(body, g.params[want.at]);
    let is_p = |e: &Expr| matches!(e.kind, ExprKind::Local(l) if all.contains(&l));
    let (mut reads, mut uses) = (0usize, 0usize);
    let mut ok = true;
    typed::walk(body, &mut |e| match &e.kind {
        ExprKind::Local(l) => reads = reads.saturating_add(usize::from(all.contains(l))),
        ExprKind::Block { stmts, .. } => {
            let lets = stmts.iter().filter_map(named);
            uses = uses.saturating_add(lets.filter(|(l, v)| all.contains(l) && is_p(v)).count());
        }
        ExprKind::CallValue { callee, .. } => {
            uses = uses.saturating_add(usize::from(is_p(callee)));
        }
        ExprKind::CallFunc { args, .. } => {
            uses = uses.saturating_add(args.iter().filter(|a| is_p(a)).count());
        }
        ExprKind::Continue {
            func: None, args, ..
        } => {
            ok &= is_p(&args[want.at]);
            uses = uses.saturating_add(args.iter().filter(|a| is_p(a)).count());
        }
        ExprKind::Continue { func: Some(_), .. } => ok = false,
        ExprKind::Loop { entries } => ok &= entries.len() == 1,
        ExprKind::Lambda { captures, .. } => ok &= !captures.iter().any(|c| all.contains(c)),
        _ => {}
    });
    (ok && reads > 0 && reads == uses).then_some(all)
}

/// Mints `want.g`'s copy, reading `want.f` where `g` read its parameter or a
/// name for it, all of them in `p`, and answers it. Named `$with`, because
/// `closures` names what it lifts out of a body `$fn`.
fn copy(
    program: &mut Program,
    want: Want,
    p: &[LocalId],
    made: &[(Want, Option<FuncIdx>)],
) -> FuncIdx {
    let mut g = program.funcs.get(want.g).clone();
    let n = made
        .iter()
        .filter(|(w, c)| w.g == want.g && c.is_some())
        .count();
    g.symbol = format!("{}$with{n}", g.symbol);
    let mut body = g
        .take_body()
        .or_ice("a function `qualifies` read has a body");
    substitute(&mut body, p, want.f);
    g.set_body(body);
    program.funcs.push(g)
}

/// Reads the function `f` wherever `e` reads a local in `p`.
fn substitute(e: &mut Expr, p: &[LocalId], f: FuncIdx) {
    if matches!(e.kind, ExprKind::Local(l) if p.contains(&l)) {
        e.kind = ExprKind::FuncRef(f);
        return;
    }
    typed::children_mut(e, &mut |c| substitute(c, p, f));
}

/// Points each call that passes a function where a copy reads it at the
/// copy, and answers whether it pointed any.
fn redirect(e: &mut Expr, known: &Map<LocalId, FuncIdx>, made: &[(Want, Option<FuncIdx>)]) -> bool {
    let mut changed = false;
    if let ExprKind::CallFunc { func, args } = &mut e.kind {
        let copy = args.iter().enumerate().find_map(|(at, a)| {
            let f = passed(a, known)?;
            let want = Want { g: *func, at, f };
            made.iter().find(|(w, _)| *w == want).and_then(|(_, c)| *c)
        });
        if let Some(copy) = copy {
            *func = copy;
            changed = true;
        }
    }
    typed::children_mut(e, &mut |c| changed |= redirect(c, known, made));
    changed
}
