//! Closure conversion: a lambda becomes a code pointer and an environment.
//!
//! `ExprKind::Lambda { captures }` already carries the capture list, and the
//! JavaScript backend never reads it — it relies on JavaScript's own lexical
//! scoping, which is exactly right for JavaScript and available on neither
//! native backend. Conversion turns a lambda into a top-level function taking
//! an environment as its first parameter, plus a construction of that
//! environment at the point the lambda was written.
//!
//! It is sound without any analysis because SPEC 10.6 forbids capturing an
//! effect-carrying value, so an environment is always plain immutable data.
//!
//! **This runs on the native branch only** (`middle::native`). Closure
//! conversion is a pessimisation in JavaScript, where an arrow function closing
//! over its scope is what the engine wants, so the JS backend is handed the
//! tree before this pass and would only undo it.
//!
//! # What comes out
//!
//! A lambda that captures nothing becomes an `FuncRef`. A function value is
//! `{ code, env }` with a null `env` in that case, and `FuncRef` is already
//! exactly it — so the empty environment is not built, not passed, and not a
//! special case anywhere downstream.
//!
//! Everything else becomes `ExprKind::Closure { func, env }`, where `env` is
//! the captured locals in capture order and the lifted function reads them back
//! out of a tuple parameter appended to its own. The type of the whole
//! expression does not change: a closure is not a different type from a
//! function, only a different way of filling one in.
//!
//! # The lifted function's locals
//!
//! A lifted body still holds the `LocalId`s of the function it came out of —
//! its own parameters, its own bindings, and the captures it reads — and a
//! `LocalId` is an index into one function's table. So the lifted function
//! gets a table of just the locals its body names, in their old order, with
//! the environment parameter at the end, and every read and binding is
//! renumbered into it ([`each_local`]).
//!
//! Handing it the parent's whole table instead made a function with `n`
//! lambdas cost `n²`: every lifted function's table, and every per-function
//! pass sized by it, held all of the parent's locals.
//!
//! # A lambda called once where it is bound
//!
//! `opt.andThen(fn(n) => n.groups.get(g).map(fn(m) => (n, m)))` is two
//! lambdas, and `middle::inline` copies each `Option` method in with its
//! lambda bound by a `let` and called once. Lifted, each would be a function
//! of its own, called with the record it reads, and answering a record built
//! out of it. So that call copied the record in and the answer out, and took a
//! count of everything in the answer that the caller then gave back.
//!
//! So a lambda a block binds and then calls once, outside any other lambda,
//! is not lifted. Its body goes where the call was, after a `let` for each
//! parameter, as `middle::inline` pastes a function's ([`paste_called`]).

use crate::compiler::middle::lower;
use crate::compiler::middle::monomorphize::{Func, FuncKind, Program};
use crate::compiler::middle::Minting;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Pattern, Stmt};
use crate::compiler::semantics::types::{FieldId, FuncIdx, LocalId, Ty};
use crate::hash::Map as HashMap;

/// Lifts every lambda to a top-level function over an explicit environment.
///
/// `mint` notes what each function minted, as in `fuse::run`. The answer says,
/// for each function, whether its body may call through a function value or
/// hand a `core/list` loop its step: a lifted function is marked when the body
/// it came out of was, which is what lets `known_calls` skip the rest without
/// walking them again.
///
/// It also answers each function named as a `core/list` loop's step. A lambda
/// there, lifted with or without captures, is named nowhere else, so
/// `known_calls` unpacks it without walking the body that handed it over.
pub fn run(program: &mut Program, mint: &mut Minting) -> (Vec<bool>, Vec<FuncIdx>) {
    let mut calls_value: Vec<bool> = Vec::new();
    let mut steps: Vec<FuncIdx> = Vec::new();
    // Where each `core/list` loop takes its step, by function: only a function
    // the program came in with is called by name.
    let slots: Vec<Option<usize>> = (program.funcs.iter())
        .map(|f| match &f.kind {
            FuncKind::Intrinsic(key) => lower::step_at(key),
            _ => None,
        })
        .collect();
    // Only the functions the program came in with: what this pass appends is
    // already converted, because a lambda nested inside another is lifted
    // while it is still part of the outer lambda's body.
    for i in program.funcs.ids() {
        mint.replay(i, &mut program.funcs);
        let func = program.funcs.get_mut(i);
        let Some(mut body) = func.take_body() else {
            continue;
        };
        // Lent to the lambdas while they are lifted, and handed back: lifting
        // reads the parent's table and names, and never the parent itself.
        let mut parent = Parent {
            locals: std::mem::take(&mut func.locals),
            symbol: std::mem::take(&mut func.symbol),
            debug_name: std::mem::take(&mut func.debug_name),
            first: program.funcs.len(),
            calls_value: false,
            steps: Vec::new(),
        };
        let start = parent.first;
        convert(&mut body, &mut parent, &mut program.funcs, &slots);
        mint.minted_from(i, start, &program.funcs);
        let func = program.funcs.get_mut(i);
        func.locals = parent.locals;
        func.symbol = parent.symbol;
        func.debug_name = parent.debug_name;
        func.set_body(body);
        steps.append(&mut parent.steps);
        if parent.calls_value {
            calls_value.resize(program.funcs.len(), false);
            let parent_row = calls_value.iter_mut().skip(i.index()).take(1);
            parent_row.for_each(|c| *c = true);
            calls_value.iter_mut().skip(start).for_each(|c| *c = true);
        }
    }
    calls_value.resize(program.funcs.len(), false);
    if crate::profile::enabled() {
        let locals = (&program.funcs).into_iter().map(|f| f.locals.len()).sum();
        crate::profile::work(crate::profile::Work::LocalsAfterClosures, locals);
    }
    (calls_value, steps)
}

/// What a lifted function inherits from the function it was written inside.
struct Parent {
    locals: typed::Locals,
    symbol: String,
    debug_name: String,
    /// Where this parent's lifted functions start in the program's table.
    ///
    /// A lifted function is numbered within its parent, not within the
    /// program, so its symbol is the same in every program that reaches the
    /// parent. Numbered program-wide, one closure added anywhere renamed every
    /// later closure, and no codegen unit holding one matched another
    /// program's.
    first: usize,
    /// Whether the parent's body, its lambdas' included, calls through a
    /// function value or hands a `core/list` loop a name as its step.
    calls_value: bool,
    /// Each function the parent's body names as a `core/list` loop's step.
    steps: Vec<FuncIdx>,
}

/// Depth first, so a lambda inside a lambda is converted while it is still in
/// the outer one's body — which is what makes one pass enough, and what makes
/// the inner one's captures resolvable: a nested lambda's parameters are
/// locals of the same table as everything else it mentions.
fn convert(
    e: &mut Expr,
    parent: &mut Parent,
    funcs: &mut Dense<FuncIdx, Func>,
    slots: &[Option<usize>],
) {
    if let ExprKind::Block { stmts, tail } = &mut e.kind {
        paste_called(stmts, tail);
    }
    typed::children_mut(e, &mut |child| convert(child, parent, funcs, slots));
    let step = match &e.kind {
        ExprKind::CallFunc { func, args } => (slots.get(func.index()))
            .copied()
            .flatten()
            .and_then(|k| args.get(k)),
        _ => None,
    };
    match step.map(|a| &a.kind) {
        // A lambda, lifted by now, or a function named by reference, which
        // `known_calls` leaves as it is.
        Some(ExprKind::Closure { func, .. } | ExprKind::FuncRef(func)) => parent.steps.push(*func),
        // A name `known_calls` may find a function for.
        Some(ExprKind::Local(_)) => parent.calls_value = true,
        _ => parent.calls_value |= matches!(e.kind, ExprKind::CallValue { .. }),
    }
    let ExprKind::Lambda {
        params,
        body,
        captures,
    } = &mut e.kind
    else {
        return;
    };

    let mut params = std::mem::take(params);
    let captures = std::mem::take(captures);
    let mut body = std::mem::replace(body, Box::new(Expr::new(ExprKind::Unit, Ty::UNIT, e.span)));

    let parent_locals = &parent.locals;
    let env_ty = Ty::tuple(captures.iter().map(|c| parent_locals.get(*c).ty));

    // The lifted function's own table: the environment, then the locals its
    // parameters and body name, in the order they are first named. Sized by
    // the lambda rather than by its parent, which may hold thousands of locals
    // and as many lambdas.
    let mut locals = typed::Locals::new();
    let env = locals.push(typed::Local {
        name: Name::new("env"),
        ty: env_ty,
        span: e.span,
    });
    let mut moved: HashMap<LocalId, LocalId> = HashMap::default();
    let mut renumber = |l: &mut LocalId| {
        *l = *moved
            .entry(*l)
            .or_insert_with(|| locals.push(parent_locals.get(*l).clone()));
    };
    params.iter_mut().for_each(&mut renumber);
    each_local(&mut body, &mut renumber);
    let inner_captures: Vec<LocalId> = captures
        .iter()
        .map(|c| {
            let mut c = *c;
            renumber(&mut c);
            c
        })
        .collect();

    // Each capture is bound out of the environment, so the body below reads
    // what it always read.
    let prologue: Vec<Stmt> = inner_captures
        .iter()
        .copied()
        .collect::<Dense<FieldId, LocalId>>()
        .entries()
        .map(|(i, c)| {
            let ty = locals.get(*c).ty;
            Stmt::Let {
                pattern: Pattern {
                    kind: PatKind::Bind {
                        local: *c,
                        sub: None,
                    },
                    ty,
                    span: e.span,
                },
                value: Expr::new(
                    ExprKind::TupleIndex {
                        base: Box::new(Expr::new(ExprKind::Local(env), env_ty, e.span)),
                        index: i,
                    },
                    ty,
                    e.span,
                ),
                span: e.span,
            }
        })
        .collect();

    let ret = body.ty;
    let inner = if prologue.is_empty() {
        *body
    } else {
        Expr::new(
            ExprKind::Block {
                stmts: prologue,
                tail: Some(body),
            },
            ret,
            e.span,
        )
    };

    let n = funcs.len().saturating_sub(parent.first);
    let mut lifted_params = vec![env];
    lifted_params.extend(params);
    let func = funcs.push(Func {
        symbol: format!("{}$fn{n}", parent.symbol),
        debug_name: format!("{} lambda {n}", parent.debug_name),
        params: lifted_params,
        locals,
        kind: FuncKind::Body(inner),
        ret,
        desc: None,
        env: true,
        span: e.span,
    });

    // Nothing captured means nothing to carry, which is the `FuncRef` a
    // top-level function already is.
    e.kind = if captures.is_empty() {
        ExprKind::FuncRef(func)
    } else {
        ExprKind::Closure {
            func,
            env: captures
                .iter()
                .map(|c| Expr::new(ExprKind::Local(*c), parent_locals.get(*c).ty, e.span))
                .collect(),
        }
    };
}

/// Pastes each lambda the block binds and calls once where it calls it
/// (the module docs' last section), and drops the binding.
///
/// Only a call outside any other lambda: pasted into one, the body would
/// read names that lambda doesn't capture. And only a body with no `?`, no
/// loop and no jump outside a lambda of its own, each of which leaves or
/// enters the function it is written in, which pasting would change.
fn paste_called(stmts: &mut Vec<Stmt>, tail: &mut Option<Box<Expr>>) {
    let mut rest = std::mem::take(stmts).into_iter();
    while let Some(st) = rest.next() {
        match st {
            Stmt::Let {
                pattern:
                    Pattern {
                        kind:
                            PatKind::Bind {
                                local: f,
                                sub: None,
                            },
                        ..
                    },
                value:
                    Expr {
                        kind: ExprKind::Lambda { params, body, .. },
                        ..
                    },
                ..
            } if stays(&body) && called_once(rest.as_slice(), tail.as_deref(), f) => {
                let mut lambda = (params, *body);
                for st in rest.as_mut_slice() {
                    let (Stmt::Let { value: e, .. } | Stmt::Expr(e)) = st;
                    paste(e, f, &mut lambda);
                }
                if let Some(t) = tail.as_deref_mut() {
                    paste(t, f, &mut lambda);
                }
            }
            st => stmts.push(st),
        }
    }
}

/// Whether the statements after a lambda's `let`, and the block's tail, call
/// it once outside any other lambda and name it nowhere else.
fn called_once(after: &[Stmt], tail: Option<&Expr>, f: LocalId) -> bool {
    let mut named = Named::default();
    let values = after.iter().map(|st| {
        let (Stmt::Let { value: e, .. } | Stmt::Expr(e)) = st;
        e
    });
    for e in values.chain(tail) {
        named.count(e, f, false);
    }
    named.calls == 1 && named.other == 0
}

/// Whether a lambda's body may run where it is called rather than as a
/// function of its own: no `?`, loop or jump outside a lambda of its own.
fn stays(body: &Expr) -> bool {
    match &body.kind {
        ExprKind::Try { .. } | ExprKind::Loop { .. } | ExprKind::Continue { .. } => false,
        ExprKind::Lambda { .. } => true,
        _ => {
            let mut ok = true;
            typed::children(body, &mut |c| ok = ok && stays(c));
            ok
        }
    }
}

/// How a block's statements after a lambda's `let` name it.
#[derive(Default)]
struct Named {
    /// As the callee of a call outside any other lambda.
    calls: usize,
    /// Any other way.
    other: usize,
}

impl Named {
    fn count(&mut self, e: &Expr, f: LocalId, in_lambda: bool) {
        match &e.kind {
            ExprKind::CallValue { callee, args } if matches!(callee.kind, ExprKind::Local(l) if l == f) =>
            {
                if in_lambda {
                    self.other = self.other.saturating_add(1);
                } else {
                    self.calls = self.calls.saturating_add(1);
                }
                args.iter().for_each(|a| self.count(a, f, in_lambda));
                return;
            }
            ExprKind::Local(l) if *l == f => self.other = self.other.saturating_add(1),
            ExprKind::Lambda { captures, body, .. } => {
                if captures.contains(&f) {
                    self.other = self.other.saturating_add(1);
                }
                self.count(body, f, true);
                return;
            }
            _ => {}
        }
        typed::children(e, &mut |c| self.count(c, f, in_lambda));
    }
}

/// Replaces the call of `f` in `e` with the lambda's body, after a `let` of
/// each argument to its parameter. [`Named`] found it outside any lambda.
fn paste(e: &mut Expr, f: LocalId, lambda: &mut (Vec<LocalId>, Expr)) {
    match &mut e.kind {
        ExprKind::CallValue { callee, args } if matches!(callee.kind, ExprKind::Local(l) if l == f) =>
        {
            let args = std::mem::take(args);
            let unit = Expr::new(ExprKind::Unit, Ty::UNIT, e.span);
            let (params, body) = std::mem::replace(lambda, (Vec::new(), unit));
            let stmts = params
                .into_iter()
                .zip(args)
                .map(|(local, arg)| Stmt::Let {
                    pattern: Pattern {
                        kind: PatKind::Bind { local, sub: None },
                        ty: arg.ty,
                        span: arg.span,
                    },
                    span: arg.span,
                    value: arg,
                })
                .collect();
            e.kind = ExprKind::Block {
                stmts,
                tail: Some(Box::new(body)),
            };
        }
        ExprKind::Lambda { .. } => {}
        _ => typed::children_mut(e, &mut |c| paste(c, f, lambda)),
    }
}

/// Hands `f` every `LocalId` in an expression: every read, every lambda
/// parameter and capture, and every name a pattern binds.
pub(crate) fn each_local(e: &mut Expr, f: &mut impl FnMut(&mut LocalId)) {
    match &mut e.kind {
        ExprKind::Local(l) => f(l),
        ExprKind::Lambda {
            params, captures, ..
        } => {
            params.iter_mut().for_each(&mut *f);
            captures.iter_mut().for_each(&mut *f);
        }
        ExprKind::Block { stmts, .. } => {
            for st in stmts.iter_mut() {
                if let Stmt::Let { pattern, .. } = st {
                    pattern_locals(pattern, f);
                }
            }
        }
        ExprKind::Match { arms, .. } => {
            for a in arms.iter_mut() {
                pattern_locals(&mut a.pattern, f);
            }
        }
        _ => {}
    }
    typed::children_mut(e, &mut |child| each_local(child, f));
}

fn pattern_locals(p: &mut Pattern, f: &mut impl FnMut(&mut LocalId)) {
    match &mut p.kind {
        PatKind::Bind { local, sub } => {
            f(local);
            if let Some(s) = sub {
                pattern_locals(s, f);
            }
        }
        PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|p| pattern_locals(p, f)),
        PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => fields
            .iter_mut()
            .for_each(|x| pattern_locals(&mut x.pattern, f)),
        PatKind::Array { elems, rest, .. } => {
            elems.iter_mut().for_each(|p| pattern_locals(p, f));
            if let typed::ArrayRest::Bound(l) = rest {
                f(l);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{run, Minting};
    use crate::compiler::middle::func_id;
    use crate::compiler::middle::local_id;
    use crate::compiler::middle::monomorphize::{Func, FuncKind, Program, ProgramRoots, Root};
    use crate::compiler::semantics::name::Name;
    use crate::compiler::semantics::typed::{Expr, ExprKind, Local};
    use crate::compiler::semantics::types::Ty;
    use crate::diagnostics::Span;
    use crate::hash::Map as HashMap;

    fn local(name: &str) -> Local {
        Local {
            name: Name::new(name),
            ty: Ty::UNIT,
            span: Span::default(),
        }
    }

    fn e(kind: ExprKind) -> Expr {
        Expr::new(kind, Ty::UNIT, Span::default())
    }

    fn program(locals: Vec<Local>, params: Vec<u32>, body: Expr) -> Program {
        Program {
            sites: Default::default(),
            funcs: [Func {
                symbol: "host".to_string(),
                debug_name: "host".to_string(),
                params: params.into_iter().map(local_id).collect(),
                locals: locals.into_iter().collect(),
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

    /// The environment is built where the lambda was written, and the lifted
    /// function takes it as its first parameter.
    #[test]
    fn a_capturing_lambda_becomes_a_closure_over_an_environment() {
        let lambda = e(ExprKind::Lambda {
            params: vec![local_id(1)],
            body: Box::new(e(ExprKind::Local(local_id(0)))),
            captures: vec![local_id(0)],
        });
        let mut p = program(vec![local("n"), local("x")], vec![0], lambda);
        run(&mut p, &mut Minting::default());

        let ExprKind::Closure { func, env } = &p.funcs.as_slice()[0].body().unwrap().kind else {
            panic!("a capturing lambda is a closure");
        };
        assert_eq!(env.len(), 1);
        let lifted = &p.funcs.as_slice()[func.index()];
        assert_eq!(lifted.params.len(), 2);
        // The environment parameter comes first, then the lambda's own.
        assert_eq!(lifted.locals.get(lifted.params[0]).name, "env");
        assert_eq!(lifted.locals.get(lifted.params[1]).name, "x");
    }

    /// A lifted function's table holds what its body names and its
    /// environment, not every local of the function it came out of: a table
    /// sizes every later per-function pass, and a function with many lambdas
    /// would hand each one all of them.
    #[test]
    fn a_lifted_table_holds_only_what_the_lambda_names() {
        let lambda = e(ExprKind::Lambda {
            params: vec![local_id(3)],
            body: Box::new(e(ExprKind::Tuple(vec![
                e(ExprKind::Local(local_id(1))),
                e(ExprKind::Local(local_id(3))),
            ]))),
            captures: vec![local_id(1)],
        });
        let names = ["a", "n", "b", "x", "c"];
        let mut p = program(names.iter().map(|n| local(n)).collect(), vec![0], lambda);
        run(&mut p, &mut Minting::default());

        let lifted = &p.funcs.as_slice()[1];
        let table: Vec<&str> = lifted.locals.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(table, ["env", "x", "n"]);
        assert_eq!(lifted.params, [local_id(0), local_id(1)]);
        let mut read = Vec::new();
        crate::compiler::semantics::typed::walk(lifted.body().unwrap(), &mut |x| {
            if let ExprKind::Local(l) = x.kind {
                read.push(l.index());
            }
        });
        // The environment, then the capture and the parameter it binds and reads.
        assert_eq!(read, [0, 2, 1]);
    }

    /// A lambda over nothing is a top-level function, and a null environment is
    /// what `FuncRef` already means.
    #[test]
    fn a_lambda_that_captures_nothing_is_a_reference() {
        let lambda = e(ExprKind::Lambda {
            params: vec![local_id(0)],
            body: Box::new(e(ExprKind::Local(local_id(0)))),
            captures: Vec::new(),
        });
        let mut p = program(vec![local("x")], Vec::new(), lambda);
        run(&mut p, &mut Minting::default());
        assert!(matches!(
            p.funcs.as_slice()[0].body().unwrap().kind,
            ExprKind::FuncRef(_)
        ));
        assert_eq!(p.funcs.len(), 2);
        assert!(p.funcs.as_slice()[1].body().is_some());
    }

    /// One pass, however deep: the inner lambda is lifted while it is still
    /// inside the outer one's body, so the outer one carries a `Closure` rather
    /// than a `Lambda` by the time it is lifted itself.
    #[test]
    fn a_lambda_inside_a_lambda_is_lifted_too() {
        let inner = e(ExprKind::Lambda {
            params: vec![local_id(2)],
            body: Box::new(e(ExprKind::Local(local_id(1)))),
            captures: vec![local_id(1)],
        });
        let outer = e(ExprKind::Lambda {
            params: vec![local_id(1)],
            body: Box::new(inner),
            captures: Vec::new(),
        });
        let mut p = program(vec![local("f"), local("a"), local("b")], Vec::new(), outer);
        run(&mut p, &mut Minting::default());
        assert_eq!(p.funcs.len(), 3);
        let mut lambdas = 0;
        for f in &p.funcs {
            if let Some(b) = f.body() {
                crate::compiler::semantics::typed::walk(b, &mut |x| {
                    if matches!(x.kind, ExprKind::Lambda { .. }) {
                        lambdas += 1;
                    }
                });
            }
        }
        assert_eq!(lambdas, 0);
    }
}
