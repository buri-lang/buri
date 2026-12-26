//! Static-subtree skipping for `web.resume`.
//!
//! A page resumed with `ui/web`'s `resume` or `resumeIn` walks the DOM the
//! server already rendered. Subtrees whose elements, styles, text, and
//! attributes are compile-time constants — with no handlers, no signals, and
//! no reactive boundaries — never need to be constructed or walked on the
//! client. Replacing each such subtree with `Node(NodeKind::Skip(n))` before
//! [`crate::compiler::middle::dce`] lets dead-code elimination drop those
//! components, helpers, and static strings from `main.mjs`, while `$adopt_skip`
//! advances the DOM cursor past the `n` elements the server wrote.
//!
//! Pure client-side apps (`ui.mount` / `ui.mountIn`), dual-mode apps that may
//! fall back to `mount`, and server entries (`web.render`) skip this pass
//! completely. Subtrees inside `When`, `Computed`, `Each`, or any closure are
//! never pruned because they can re-render on the client after resume.

use crate::compiler::middle::dce;
use crate::compiler::middle::monomorphize::{FuncKind, Program};
use crate::compiler::semantics::intern::TyKindIn;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Pattern};
use crate::compiler::semantics::types::{FuncIdx, LocalId, Prim, Ty, TyConId, VariantId};
use crate::diagnostics::Invariant;
use crate::hash::{Map as HashMap, Set as HashSet};

const NODE_EMPTY: usize = 0;
const NODE_TEXT: usize = 1;
const NODE_HEADING: usize = 2;
const NODE_STACK: usize = 3;
const NODE_REGION: usize = 4;
const NODE_LINK: usize = 6;
const NODE_IMAGE: usize = 7;
const NODE_ICON: usize = 8;
const NODE_PROGRESS: usize = 17;
const NODE_WHEN: usize = 18;
const NODE_COMPUTED: usize = 19;
const NODE_EACH: usize = 20;
const NODE_SKIP: usize = 26;

/// Rewrites compile-time-constant static UI subtrees to `NodeKind::Skip(n)`
/// in resume-only programs.
pub fn run(program: &mut Program) {
    if !program.roots.tests().is_empty() {
        return;
    }
    let Some(node_kind_con) = program.shapes.node else {
        return;
    };

    // Fast exit before any reachability walk: programs that never call
    // `web.resume` or `web.resumeIn` pay only one scan of the function table.
    let any_resume = program.funcs.iter().any(|func| {
        matches!(
            &func.kind,
            FuncKind::Intrinsic(key) if matches!(key.as_str(), "ui_web.resume" | "ui_web.resumeIn")
        )
    });
    if !any_resume {
        return;
    }

    let roots = dce::program_roots(program);
    let reached = dce::reachable(program, &roots, dce::Chunks::Followed);

    for (func_idx, func) in program.funcs.entries() {
        if !*reached.get(func_idx) {
            continue;
        }
        if let FuncKind::Intrinsic(key) = &func.kind {
            if matches!(
                key.as_str(),
                "ui_node.mount"
                    | "ui_node.mountIn"
                    | "ui_web.render"
                    | "host_testing.mount"
                    | "host_testing.render"
                    | "host_testing.renderAt"
                    | "host_testing.renderWide"
                    | "host_testing.snapshot"
            ) {
                return;
            }
        }
    }

    let node_con = find_node_wrapper_con(program, &reached)
        .or_ice("a program reaching `ui_web.resume` passes a `Node<C>`");

    let must_construct = compute_must_construct(program, &reached, node_kind_con);

    // Snapshot immutable bodies for symbolic evaluation while rewriting
    // resume-only functions in place.
    let targets: Vec<(FuncIdx, Expr)> = program
        .funcs
        .entries()
        .filter_map(|(idx, func)| {
            (*reached.get(idx) && !*must_construct.get(idx))
                .then(|| func.body().cloned().map(|b| (idx, b)))
                .flatten()
        })
        .collect();

    for (func_idx, mut body) in targets {
        let mut protected_locals = HashSet::default();
        collect_must_construct_locals(&body, node_kind_con, false, &mut protected_locals);
        let env = HashMap::default();
        rewrite_expr(
            program,
            node_con,
            node_kind_con,
            &protected_locals,
            &env,
            &mut body,
        );
        program.funcs.get_mut(func_idx).set_body(body);
    }
}

/// Finds `ui/node`'s `Node` wrapper `TyConId` from the `root` argument at a
/// reachable `ui_web.resume` or `ui_web.resumeIn` call site.
fn find_node_wrapper_con(program: &Program, reached: &Dense<FuncIdx, bool>) -> Option<TyConId> {
    let mut found = None;
    for (func_idx, func) in program.funcs.entries() {
        if !*reached.get(func_idx) {
            continue;
        }
        if let Some(body) = func.body() {
            typed::walk(body, &mut |e| {
                if let ExprKind::CallFunc { func: callee, args } = &e.kind {
                    if let FuncKind::Intrinsic(key) = &program.funcs.get(*callee).kind {
                        let root_arg = match key.as_str() {
                            "ui_web.resume" => args.get(1),
                            "ui_web.resumeIn" => args.get(2),
                            _ => None,
                        };
                        if let Some(arg) = root_arg {
                            found = arg.ty.head();
                        }
                    }
                }
            });
        }
    }
    found
}

fn is_reactive_boundary(con: TyConId, variant: VariantId, node_kind_con: TyConId) -> bool {
    con == node_kind_con && matches!(variant.index(), NODE_WHEN | NODE_COMPUTED | NODE_EACH)
}

fn compute_must_construct(
    program: &Program,
    reached: &Dense<FuncIdx, bool>,
    node_kind_con: TyConId,
) -> Dense<FuncIdx, bool> {
    let mut must = program.funcs.map(|_| false);
    let mut worklist = Vec::new();

    let mark = |idx: FuncIdx, must: &mut Dense<FuncIdx, bool>, worklist: &mut Vec<FuncIdx>| {
        if !*must.get(idx) {
            *must.get_mut(idx) = true;
            worklist.push(idx);
        }
    };

    for (func_idx, func) in program.funcs.entries() {
        if !*reached.get(func_idx) {
            continue;
        }
        if let Some(body) = func.body() {
            collect_must_construct_funcs(body, node_kind_con, false, &mut |callee| {
                mark(callee, &mut must, &mut worklist);
            });
        }
    }

    while let Some(func_idx) = worklist.pop() {
        if let Some(body) = program.funcs.get(func_idx).body() {
            collect_must_construct_funcs(body, node_kind_con, true, &mut |callee| {
                mark(callee, &mut must, &mut worklist);
            });
        }
    }

    must
}

fn collect_must_construct_funcs(
    expr: &Expr,
    node_kind_con: TyConId,
    in_dynamic: bool,
    on_func: &mut impl FnMut(FuncIdx),
) {
    match &expr.kind {
        ExprKind::FuncRef(f) => on_func(*f),
        ExprKind::Lambda { body, .. } => {
            collect_must_construct_funcs(body, node_kind_con, true, on_func);
        }
        ExprKind::CallFunc { func, args } => {
            if in_dynamic {
                on_func(*func);
            }
            for arg in args {
                collect_must_construct_funcs(arg, node_kind_con, in_dynamic, on_func);
            }
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            let child_dynamic = in_dynamic || is_reactive_boundary(*con, *variant, node_kind_con);
            for arg in args {
                collect_must_construct_funcs(arg, node_kind_con, child_dynamic, on_func);
            }
        }
        _ => typed::children(expr, &mut |child| {
            collect_must_construct_funcs(child, node_kind_con, in_dynamic, on_func);
        }),
    }
}

fn collect_must_construct_locals(
    expr: &Expr,
    node_kind_con: TyConId,
    in_dynamic: bool,
    out: &mut HashSet<LocalId>,
) {
    match &expr.kind {
        ExprKind::Local(id) if in_dynamic => {
            out.insert(*id);
        }
        ExprKind::Lambda { body, captures, .. } => {
            for cap in captures {
                out.insert(*cap);
            }
            collect_must_construct_locals(body, node_kind_con, true, out);
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            let child_dynamic = in_dynamic || is_reactive_boundary(*con, *variant, node_kind_con);
            for arg in args {
                collect_must_construct_locals(arg, node_kind_con, child_dynamic, out);
            }
        }
        ExprKind::Block { stmts, tail } => {
            if let Some(t) = tail {
                collect_must_construct_locals(t, node_kind_con, in_dynamic, out);
            }
            for stmt in stmts.iter().rev() {
                let (pattern, value) = stmt
                    .as_let()
                    .or_ice("binary entries contain only `let` statements");
                let mut bound = Vec::new();
                pattern.binds(&mut bound);
                let stmt_dynamic = in_dynamic || bound.iter().any(|id| out.contains(id));
                collect_must_construct_locals(value, node_kind_con, stmt_dynamic, out);
            }
        }
        _ => typed::children(expr, &mut |child| {
            collect_must_construct_locals(child, node_kind_con, in_dynamic, out);
        }),
    }
}

// ---------------------------------------------------------------------------
// Symbolic compile-time constant evaluation for static UI subtrees
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Val {
    Scalar,
    Struct(Vec<Val>),
    Enum(VariantId, Vec<Val>),
    Array,
}

impl Val {
    fn into_struct_fields(self) -> Option<Vec<Val>> {
        match self {
            Val::Struct(fields) => Some(fields),
            _ => None,
        }
    }

    fn as_enum(&self) -> Option<(VariantId, &[Val])> {
        match self {
            Val::Enum(v, args) => Some((*v, args)),
            _ => None,
        }
    }
}

fn is_static_element_node(
    program: &Program,
    node_kind_con: TyConId,
    expr: &Expr,
    env: &HashMap<LocalId, Val>,
) -> bool {
    let mut active = Vec::new();
    let Some(val) = eval_const(program, node_kind_con, expr, env, &mut active) else {
        return false;
    };
    let fields = val
        .into_struct_fields()
        .or_ice("`Node<C>` evaluates to a 1-field struct");
    let (variant, _) = fields
        .first()
        .and_then(Val::as_enum)
        .or_ice("`Node<C>` wraps a `NodeKind<C>` enum");
    matches!(
        variant.index(),
        NODE_TEXT
            | NODE_HEADING
            | NODE_STACK
            | NODE_REGION
            | NODE_LINK
            | NODE_IMAGE
            | NODE_ICON
            | NODE_PROGRESS
    )
}

fn eval_const(
    program: &Program,
    node_kind_con: TyConId,
    expr: &Expr,
    env: &HashMap<LocalId, Val>,
    active: &mut Vec<FuncIdx>,
) -> Option<Val> {
    match &expr.kind {
        ExprKind::Int(..)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit => Some(Val::Scalar),
        ExprKind::Local(id) => env.get(id).cloned(),
        ExprKind::StructLit { fields, .. } => {
            let mut vals = Vec::with_capacity(fields.len());
            for f in fields {
                vals.push(eval_const(program, node_kind_con, f, env, active)?);
            }
            Some(Val::Struct(vals))
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            if *con == node_kind_con && !is_skippable_node_kind(variant.index()) {
                return None;
            }
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval_const(program, node_kind_con, a, env, active)?);
            }
            Some(Val::Enum(*variant, vals))
        }
        ExprKind::Array { elems, .. } => {
            for e in elems {
                eval_const(program, node_kind_con, e, env, active)?;
            }
            Some(Val::Array)
        }
        ExprKind::Field { base, index } => {
            let fields = eval_const(program, node_kind_con, base, env, active)?
                .into_struct_fields()
                .or_ice("field access base evaluates to a struct");
            fields.get(index.index()).cloned()
        }
        ExprKind::Block { stmts, tail } => {
            let mut local_env = env.clone();
            for stmt in stmts {
                let (pattern, value) = stmt
                    .as_let()
                    .or_ice("binary entries contain only `let` statements");
                let v = eval_const(program, node_kind_con, value, &local_env, active)?;
                let _ = match_pattern(pattern, &v, &mut local_env);
            }
            match tail {
                Some(t) => eval_const(program, node_kind_con, t, &local_env, active),
                None => Some(Val::Scalar),
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            let val = eval_const(program, node_kind_con, scrutinee, env, active)?;
            for arm in arms {
                let mut arm_env = env.clone();
                if match_pattern(&arm.pattern, &val, &mut arm_env) {
                    return eval_const(program, node_kind_con, &arm.body, &arm_env, active);
                }
            }
            None
        }
        ExprKind::CallFunc { func, args } => {
            let callee = program.funcs.get(*func);
            if let FuncKind::Intrinsic(key) = &callee.kind {
                return (key == "ui_node.rootScope").then_some(Val::Scalar);
            }
            if active.contains(func) {
                return None;
            }
            let body = callee.body()?;
            let mut callee_env = HashMap::default();
            for (param, arg) in callee.params.iter().zip(args) {
                let v = eval_const(program, node_kind_con, arg, env, active)?;
                callee_env.insert(*param, v);
            }
            active.push(*func);
            let result = eval_const(program, node_kind_con, body, &callee_env, active);
            active.pop();
            result
        }
        _ => None,
    }
}

fn is_skippable_node_kind(tag: usize) -> bool {
    matches!(
        tag,
        NODE_EMPTY
            | NODE_TEXT
            | NODE_HEADING
            | NODE_STACK
            | NODE_REGION
            | NODE_LINK
            | NODE_IMAGE
            | NODE_ICON
            | NODE_PROGRESS
    )
}

fn match_pattern(pat: &Pattern, val: &Val, env: &mut HashMap<LocalId, Val>) -> bool {
    match &pat.kind {
        PatKind::Wild => true,
        PatKind::Bind { local, sub: None } => {
            env.insert(*local, val.clone());
            true
        }
        PatKind::Variant {
            variant, fields, ..
        } => {
            let (vvar, vals) = val
                .as_enum()
                .or_ice("variant pattern scrutinizes an enum value");
            vvar == *variant
                && fields.iter().all(|fp| {
                    let field_val = vals
                        .get(fp.index.index())
                        .or_ice("variant field index in bounds");
                    match_pattern(&fp.pattern, field_val, env)
                })
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Rewriting resume-only expressions
// ---------------------------------------------------------------------------

fn rewrite_expr(
    program: &Program,
    node_con: TyConId,
    node_kind_con: TyConId,
    protected_locals: &HashSet<LocalId>,
    env: &HashMap<LocalId, Val>,
    expr: &mut Expr,
) {
    // If this expression itself is a static `Node<C>`, replace it with `Skip(1)`.
    if let TyKindIn::Con(con, targs) = expr.ty.kind() {
        if *con == node_con && is_static_element_node(program, node_kind_con, expr, env) {
            let targs = targs.to_vec();
            *expr = make_skip_node(node_con, node_kind_con, expr.ty, targs, 1, expr.span);
            return;
        }
    }

    match &mut expr.kind {
        // Never prune inside closures or reactive boundaries.
        ExprKind::Lambda { .. } => return,
        ExprKind::EnumLit { con, variant, .. }
            if is_reactive_boundary(*con, *variant, node_kind_con) =>
        {
            return;
        }

        ExprKind::Block { stmts, tail } => {
            let mut local_env = env.clone();
            for stmt in stmts {
                let (pattern, value) = stmt
                    .as_let_mut()
                    .or_ice("binary entries contain only `let` statements");
                let mut bound = Vec::new();
                pattern.binds(&mut bound);
                let is_protected = bound.iter().any(|id| protected_locals.contains(id));
                let mut active = Vec::new();
                if let Some(v) = eval_const(program, node_kind_con, value, &local_env, &mut active)
                {
                    let _ = match_pattern(pattern, &v, &mut local_env);
                }
                if !is_protected {
                    rewrite_expr(
                        program,
                        node_con,
                        node_kind_con,
                        protected_locals,
                        &local_env,
                        value,
                    );
                }
            }
            if let Some(t) = tail {
                rewrite_expr(
                    program,
                    node_con,
                    node_kind_con,
                    protected_locals,
                    &local_env,
                    t,
                );
            }
            return;
        }

        ExprKind::Array { elem, elems } => {
            if let TyKindIn::Con(con, targs) = elem.kind() {
                if *con == node_con {
                    let targs = targs.to_vec();
                    let mut out: Vec<Expr> = Vec::with_capacity(elems.len());
                    let mut pending: usize = 0;
                    let mut pending_span = crate::diagnostics::Span::NONE;
                    for mut e in std::mem::take(elems) {
                        if is_static_element_node(program, node_kind_con, &e, env) {
                            if pending == 0 {
                                pending_span = e.span;
                            }
                            pending = pending.saturating_add(1);
                        } else {
                            if pending > 0 {
                                out.push(make_skip_node(
                                    node_con,
                                    node_kind_con,
                                    *elem,
                                    targs.clone(),
                                    pending,
                                    pending_span,
                                ));
                                pending = 0;
                            }
                            rewrite_expr(
                                program,
                                node_con,
                                node_kind_con,
                                protected_locals,
                                env,
                                &mut e,
                            );
                            out.push(e);
                        }
                    }
                    if pending > 0 {
                        out.push(make_skip_node(
                            node_con,
                            node_kind_con,
                            *elem,
                            targs,
                            pending,
                            pending_span,
                        ));
                    }
                    *elems = out;
                    return;
                }
            }
            for e in elems.iter_mut() {
                rewrite_expr(program, node_con, node_kind_con, protected_locals, env, e);
            }
            return;
        }

        _ => {}
    }

    typed::children_mut(expr, &mut |child| {
        rewrite_expr(
            program,
            node_con,
            node_kind_con,
            protected_locals,
            env,
            child,
        );
    });
}

fn make_skip_node(
    node_con: TyConId,
    node_kind_con: TyConId,
    node_ty: Ty,
    targs: Vec<Ty>,
    count: usize,
    span: crate::diagnostics::Span,
) -> Expr {
    let node_kind_ty = Ty::con(node_kind_con, targs.iter().copied());
    let int_ty = Ty::con(Prim::I64.con(), []);
    let count_expr = Expr::new(
        ExprKind::Int(typed::Magnitude::new(count as u128), false),
        int_ty,
        span,
    );
    let kind_expr = Expr::new(
        ExprKind::EnumLit {
            con: node_kind_con,
            targs: targs.clone(),
            variant: VariantId::declared(NODE_SKIP),
            args: vec![count_expr],
        },
        node_kind_ty,
        span,
    );
    Expr::new(
        ExprKind::StructLit {
            con: node_con,
            targs,
            fields: vec![kind_expr],
        },
        node_ty,
        span,
    )
}
