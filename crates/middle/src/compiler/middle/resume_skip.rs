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
use crate::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Pattern, Stmt};
use crate::compiler::semantics::types::{FuncIdx, LocalId, Prim, Ty, TyConId, VariantId};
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

const MAX_EVAL_DEPTH: usize = 24;

/// Rewrites compile-time-constant static UI subtrees to `NodeKind::Skip(n)`
/// in resume-only programs.
pub fn run(program: &mut Program) {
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

    let mut has_resume = false;
    let mut has_construct_root = false;
    for (func_idx, func) in program.funcs.entries() {
        if !*reached.get(func_idx) {
            continue;
        }
        if let FuncKind::Intrinsic(key) = &func.kind {
            match key.as_str() {
                "ui_web.resume" | "ui_web.resumeIn" => has_resume = true,
                "ui_node.mount"
                | "ui_node.mountIn"
                | "ui_web.render"
                | "host_testing.mount"
                | "host_testing.render"
                | "host_testing.renderAt"
                | "host_testing.renderWide"
                | "host_testing.snapshot" => has_construct_root = true,
                _ => {}
            }
        }
    }
    if !has_resume || has_construct_root {
        return;
    }

    let Some(node_con) = find_node_wrapper_con(program, &reached) else {
        return;
    };

    // Functions whose return value is directly a reactive boundary (`When`,
    // `Computed`, `Each`) — i.e., uninlined `ui.choose` / `ui.computed` /
    // `ui.each` constructors. Arguments passed to them may be rebuilt on the
    // client after resume, so they must remain constructible.
    let mut reactive_boundary = program.funcs.map(|_| false);
    for (func_idx, func) in program.funcs.entries() {
        if !*reached.get(func_idx) {
            continue;
        }
        if let Some(body) = func.body() {
            if returns_reactive_boundary(body, node_kind_con) {
                *reactive_boundary.get_mut(func_idx) = true;
            }
        }
    }

    let must_construct =
        compute_must_construct(program, &reached, node_kind_con, &reactive_boundary);

    // Snapshot immutable bodies for symbolic evaluation while rewriting
    // resume-only functions in place.
    let targets: Vec<FuncIdx> = program
        .funcs
        .entries()
        .filter_map(|(idx, func)| {
            (*reached.get(idx) && !*must_construct.get(idx) && func.body().is_some()).then_some(idx)
        })
        .collect();

    for func_idx in targets {
        let mut body = match program.funcs.get(func_idx).body() {
            Some(b) => b.clone(),
            None => continue,
        };
        let mut protected_locals = HashSet::default();
        collect_must_construct_locals(
            &body,
            node_kind_con,
            &reactive_boundary,
            false,
            &mut protected_locals,
        );
        let env = HashMap::default();
        rewrite_expr(
            program,
            node_con,
            node_kind_con,
            &reactive_boundary,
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
        let Some(body) = func.body() else {
            continue;
        };
        typed::walk(body, &mut |e| {
            if found.is_some() {
                return;
            }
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
        if found.is_some() {
            return found;
        }
    }
    None
}

fn returns_reactive_boundary(expr: &Expr, node_kind_con: TyConId) -> bool {
    match &expr.kind {
        ExprKind::Block {
            tail: Some(tail), ..
        } => returns_reactive_boundary(tail, node_kind_con),
        ExprKind::StructLit { fields, .. } => {
            fields.len() == 1
                && fields
                    .first()
                    .is_some_and(|inner| returns_reactive_boundary(inner, node_kind_con))
        }
        ExprKind::EnumLit { con, variant, .. } => {
            *con == node_kind_con
                && matches!(variant.index(), NODE_WHEN | NODE_COMPUTED | NODE_EACH)
        }
        _ => false,
    }
}

fn compute_must_construct(
    program: &Program,
    reached: &Dense<FuncIdx, bool>,
    node_kind_con: TyConId,
    reactive_boundary: &Dense<FuncIdx, bool>,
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
        if *reactive_boundary.get(func_idx) {
            mark(func_idx, &mut must, &mut worklist);
        }
        if let Some(body) = func.body() {
            collect_must_construct_funcs(
                body,
                node_kind_con,
                reactive_boundary,
                false,
                &mut |callee| mark(callee, &mut must, &mut worklist),
            );
        }
    }

    while let Some(func_idx) = worklist.pop() {
        if let Some(body) = program.funcs.get(func_idx).body() {
            collect_must_construct_funcs(
                body,
                node_kind_con,
                reactive_boundary,
                true,
                &mut |callee| mark(callee, &mut must, &mut worklist),
            );
        }
    }

    must
}

fn collect_must_construct_funcs(
    expr: &Expr,
    node_kind_con: TyConId,
    reactive_boundary: &Dense<FuncIdx, bool>,
    in_dynamic: bool,
    on_func: &mut impl FnMut(FuncIdx),
) {
    match &expr.kind {
        ExprKind::FuncRef(f) => on_func(*f),
        ExprKind::Lambda { body, .. } => {
            collect_must_construct_funcs(body, node_kind_con, reactive_boundary, true, on_func);
        }
        ExprKind::CallFunc { func, args } => {
            if in_dynamic {
                on_func(*func);
            }
            let child_dynamic = in_dynamic || *reactive_boundary.get(*func);
            for arg in args {
                collect_must_construct_funcs(
                    arg,
                    node_kind_con,
                    reactive_boundary,
                    child_dynamic,
                    on_func,
                );
            }
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            let child_dynamic = in_dynamic
                || (*con == node_kind_con
                    && matches!(variant.index(), NODE_WHEN | NODE_COMPUTED | NODE_EACH));
            for arg in args {
                collect_must_construct_funcs(
                    arg,
                    node_kind_con,
                    reactive_boundary,
                    child_dynamic,
                    on_func,
                );
            }
        }
        _ => typed::children(expr, &mut |child| {
            collect_must_construct_funcs(
                child,
                node_kind_con,
                reactive_boundary,
                in_dynamic,
                on_func,
            );
        }),
    }
}

fn collect_must_construct_locals(
    expr: &Expr,
    node_kind_con: TyConId,
    reactive_boundary: &Dense<FuncIdx, bool>,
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
            collect_must_construct_locals(body, node_kind_con, reactive_boundary, true, out);
        }
        ExprKind::CallFunc { func, args } => {
            let child_dynamic = in_dynamic || *reactive_boundary.get(*func);
            for arg in args {
                collect_must_construct_locals(
                    arg,
                    node_kind_con,
                    reactive_boundary,
                    child_dynamic,
                    out,
                );
            }
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            let child_dynamic = in_dynamic
                || (*con == node_kind_con
                    && matches!(variant.index(), NODE_WHEN | NODE_COMPUTED | NODE_EACH));
            for arg in args {
                collect_must_construct_locals(
                    arg,
                    node_kind_con,
                    reactive_boundary,
                    child_dynamic,
                    out,
                );
            }
        }
        _ => typed::children(expr, &mut |child| {
            collect_must_construct_locals(child, node_kind_con, reactive_boundary, in_dynamic, out);
        }),
    }
}

// ---------------------------------------------------------------------------
// Symbolic compile-time constant evaluation for static UI subtrees
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Val {
    Scalar,
    Bool(bool),
    Int(usize),
    Struct(TyConId, Vec<Val>),
    Enum(TyConId, VariantId, Vec<Val>),
    Tuple(Vec<Val>),
    Array,
}

fn static_node_count(
    program: &Program,
    node_con: TyConId,
    node_kind_con: TyConId,
    expr: &Expr,
    env: &HashMap<LocalId, Val>,
) -> Option<usize> {
    let val = eval_const(program, node_kind_con, expr, env, 0)?;
    match val {
        Val::Struct(con, fields) if con == node_con && fields.len() == 1 => match fields.first() {
            Some(Val::Enum(kcon, variant, args)) if *kcon == node_kind_con => match variant.index()
            {
                NODE_EMPTY => Some(0),
                NODE_TEXT | NODE_HEADING | NODE_STACK | NODE_REGION | NODE_LINK | NODE_IMAGE
                | NODE_ICON | NODE_PROGRESS => Some(1),
                NODE_SKIP => match args.first() {
                    Some(Val::Int(n)) => Some(*n),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

fn eval_const(
    program: &Program,
    node_kind_con: TyConId,
    expr: &Expr,
    env: &HashMap<LocalId, Val>,
    depth: usize,
) -> Option<Val> {
    if depth > MAX_EVAL_DEPTH {
        return None;
    }
    match &expr.kind {
        ExprKind::Int(m, false) => match usize::try_from(m.get()) {
            Ok(n) => Some(Val::Int(n)),
            Err(_) => Some(Val::Scalar),
        },
        ExprKind::Int(_, true)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Unit => Some(Val::Scalar),
        ExprKind::Bool(b) => Some(Val::Bool(*b)),
        ExprKind::Local(id) => env.get(id).cloned(),
        ExprKind::StructLit { con, fields, .. } => {
            let next_depth = depth.saturating_add(1);
            let mut vals = Vec::with_capacity(fields.len());
            for f in fields {
                vals.push(eval_const(program, node_kind_con, f, env, next_depth)?);
            }
            Some(Val::Struct(*con, vals))
        }
        ExprKind::StructUpdate { con, base, updates } => {
            let next_depth = depth.saturating_add(1);
            let Val::Struct(base_con, mut vals) =
                eval_const(program, node_kind_con, base, env, next_depth)?
            else {
                return None;
            };
            if base_con != *con {
                return None;
            }
            for (field_id, val_expr) in updates {
                let slot = vals.get_mut(field_id.index())?;
                *slot = eval_const(program, node_kind_con, val_expr, env, next_depth)?;
            }
            Some(Val::Struct(*con, vals))
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            if *con == node_kind_con && !is_skippable_node_kind(variant.index()) {
                return None;
            }
            let next_depth = depth.saturating_add(1);
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval_const(program, node_kind_con, a, env, next_depth)?);
            }
            if *con == node_kind_con && variant.index() == NODE_LINK {
                // `onFollow` is field 3 of `NodeKind::Link`; require `.None`.
                match vals.get(3) {
                    Some(Val::Enum(_, v, _)) if *v == VariantId::NONE => {}
                    _ => return None,
                }
            }
            Some(Val::Enum(*con, *variant, vals))
        }
        ExprKind::Tuple(elems) => {
            let next_depth = depth.saturating_add(1);
            let mut vals = Vec::with_capacity(elems.len());
            for e in elems {
                vals.push(eval_const(program, node_kind_con, e, env, next_depth)?);
            }
            Some(Val::Tuple(vals))
        }
        ExprKind::Array { elems, .. } => {
            let next_depth = depth.saturating_add(1);
            for e in elems {
                eval_const(program, node_kind_con, e, env, next_depth)?;
            }
            Some(Val::Array)
        }
        ExprKind::Field { base, index } => {
            match eval_const(program, node_kind_con, base, env, depth.saturating_add(1))? {
                Val::Struct(_, fields) => fields.get(index.index()).cloned(),
                _ => None,
            }
        }
        ExprKind::TupleIndex { base, index } => {
            match eval_const(program, node_kind_con, base, env, depth.saturating_add(1))? {
                Val::Tuple(elems) => elems.get(index.index()).cloned(),
                _ => None,
            }
        }
        ExprKind::Block { stmts, tail } => {
            let next_depth = depth.saturating_add(1);
            let mut local_env = env.clone();
            for stmt in stmts {
                match stmt {
                    Stmt::Let { pattern, value, .. } => {
                        let v = eval_const(program, node_kind_con, value, &local_env, next_depth)?;
                        if !match_pattern(pattern, &v, &mut local_env) {
                            return None;
                        }
                    }
                    Stmt::Expr(_) => return None,
                }
            }
            match tail {
                Some(t) => eval_const(program, node_kind_con, t, &local_env, next_depth),
                None => Some(Val::Scalar),
            }
        }
        ExprKind::If { cond, then, else_ } => {
            let next_depth = depth.saturating_add(1);
            let Val::Bool(b) = eval_const(program, node_kind_con, cond, env, next_depth)? else {
                return None;
            };
            eval_const(
                program,
                node_kind_con,
                if b { then } else { else_ },
                env,
                next_depth,
            )
        }
        ExprKind::Match { scrutinee, arms } => {
            let next_depth = depth.saturating_add(1);
            let val = eval_const(program, node_kind_con, scrutinee, env, next_depth)?;
            for arm in arms {
                if arm.guard.is_some() {
                    return None;
                }
                let mut arm_env = env.clone();
                if match_pattern(&arm.pattern, &val, &mut arm_env) {
                    return eval_const(program, node_kind_con, &arm.body, &arm_env, next_depth);
                }
            }
            None
        }
        ExprKind::CallFunc { func, args } => {
            let callee = program.funcs.get(*func);
            if let FuncKind::Intrinsic(key) = &callee.kind {
                if key == "ui_node.rootScope" {
                    return Some(Val::Scalar);
                }
                return None;
            }
            let body = callee.body()?;
            if callee.params.len() != args.len() {
                return None;
            }
            let next_depth = depth.saturating_add(1);
            let mut callee_env = HashMap::default();
            for (param, arg) in callee.params.iter().zip(args) {
                let v = eval_const(program, node_kind_con, arg, env, next_depth)?;
                callee_env.insert(*param, v);
            }
            eval_const(program, node_kind_con, body, &callee_env, next_depth)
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
            | NODE_SKIP
    )
}

fn match_pattern(pat: &Pattern, val: &Val, env: &mut HashMap<LocalId, Val>) -> bool {
    match &pat.kind {
        PatKind::Wild | PatKind::Unit => true,
        PatKind::Bind { local, sub } => {
            if let Some(inner) = sub {
                if !match_pattern(inner, val, env) {
                    return false;
                }
            }
            env.insert(*local, val.clone());
            true
        }
        PatKind::Bool(b) => matches!(val, Val::Bool(v) if v == b),
        PatKind::Tuple(pats) => match val {
            Val::Tuple(vals) if pats.len() == vals.len() => {
                pats.iter().zip(vals).all(|(p, v)| match_pattern(p, v, env))
            }
            _ => false,
        },
        PatKind::Struct { con, fields } => match val {
            Val::Struct(vcon, vals) if vcon == con => fields.iter().all(|fp| {
                vals.get(fp.index.index())
                    .is_some_and(|v| match_pattern(&fp.pattern, v, env))
            }),
            _ => false,
        },
        PatKind::Variant {
            con,
            variant,
            fields,
        } => match val {
            Val::Enum(vcon, vvar, vals) if vcon == con && vvar == variant => {
                fields.iter().all(|fp| {
                    vals.get(fp.index.index())
                        .is_some_and(|v| match_pattern(&fp.pattern, v, env))
                })
            }
            _ => false,
        },
        PatKind::Or(alts) => alts.iter().any(|p| {
            let mut branch = env.clone();
            if match_pattern(p, val, &mut branch) {
                *env = branch;
                true
            } else {
                false
            }
        }),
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
    reactive_boundary: &Dense<FuncIdx, bool>,
    protected_locals: &HashSet<LocalId>,
    env: &HashMap<LocalId, Val>,
    expr: &mut Expr,
) {
    // If this expression itself is a static `Node<C>`, replace it with `Skip(n)`.
    if expr.ty.head() == Some(node_con) {
        if let Some(count) = static_node_count(program, node_con, node_kind_con, expr, env) {
            if count > 0 {
                *expr = make_skip_node(node_con, node_kind_con, expr.ty, count, expr.span);
            }
            return;
        }
    }

    match &mut expr.kind {
        // Never prune inside closures or reactive boundaries.
        ExprKind::Lambda { .. } => return,
        ExprKind::EnumLit { con, variant, .. }
            if *con == node_kind_con
                && matches!(variant.index(), NODE_WHEN | NODE_COMPUTED | NODE_EACH) =>
        {
            return;
        }
        ExprKind::CallFunc { func, .. } if *reactive_boundary.get(*func) => return,

        ExprKind::Block { stmts, tail } => {
            let mut local_env = env.clone();
            for stmt in stmts {
                match stmt {
                    Stmt::Let { pattern, value, .. } => {
                        let mut bound = Vec::new();
                        pattern.binds(&mut bound);
                        let is_protected = bound.iter().any(|id| protected_locals.contains(id));
                        if let Some(v) = eval_const(program, node_kind_con, value, &local_env, 0) {
                            let _ = match_pattern(pattern, &v, &mut local_env);
                        }
                        if !is_protected {
                            rewrite_expr(
                                program,
                                node_con,
                                node_kind_con,
                                reactive_boundary,
                                protected_locals,
                                &local_env,
                                value,
                            );
                        }
                    }
                    Stmt::Expr(e) => {
                        rewrite_expr(
                            program,
                            node_con,
                            node_kind_con,
                            reactive_boundary,
                            protected_locals,
                            &local_env,
                            e,
                        );
                    }
                }
            }
            if let Some(t) = tail {
                rewrite_expr(
                    program,
                    node_con,
                    node_kind_con,
                    reactive_boundary,
                    protected_locals,
                    &local_env,
                    t,
                );
            }
            return;
        }

        ExprKind::Array { elem, elems } => {
            for e in elems.iter_mut() {
                rewrite_expr(
                    program,
                    node_con,
                    node_kind_con,
                    reactive_boundary,
                    protected_locals,
                    env,
                    e,
                );
            }
            if elem.head() == Some(node_con) {
                coalesce_skips(node_con, node_kind_con, *elem, elems);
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
            reactive_boundary,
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
    count: usize,
    span: crate::diagnostics::Span,
) -> Expr {
    let targs = match node_ty.kind() {
        TyKindIn::Con(_, args) => args.to_vec(),
        _ => Vec::new(),
    };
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

fn skip_count_of(expr: &Expr, node_con: TyConId, node_kind_con: TyConId) -> Option<usize> {
    let ExprKind::StructLit { con, fields, .. } = &expr.kind else {
        return None;
    };
    if *con != node_con || fields.len() != 1 {
        return None;
    }
    let Some(ExprKind::EnumLit {
        con: kcon,
        variant,
        args,
        ..
    }) = fields.first().map(|f| &f.kind)
    else {
        return None;
    };
    if *kcon != node_kind_con {
        return None;
    }
    if variant.index() == NODE_EMPTY {
        return Some(0);
    }
    if variant.index() == NODE_SKIP {
        if let Some(ExprKind::Int(m, false)) = args.first().map(|a| &a.kind) {
            return usize::try_from(m.get()).ok();
        }
    }
    None
}

fn coalesce_skips(node_con: TyConId, node_kind_con: TyConId, node_ty: Ty, elems: &mut Vec<Expr>) {
    let mut out: Vec<Expr> = Vec::with_capacity(elems.len());
    let mut pending: usize = 0;
    let mut pending_span = crate::diagnostics::Span::NONE;
    for elem in std::mem::take(elems) {
        if let Some(n) = skip_count_of(&elem, node_con, node_kind_con) {
            if pending == 0 {
                pending_span = elem.span;
            }
            pending = pending.saturating_add(n);
        } else {
            if pending > 0 {
                out.push(make_skip_node(
                    node_con,
                    node_kind_con,
                    node_ty,
                    pending,
                    pending_span,
                ));
                pending = 0;
            }
            out.push(elem);
        }
    }
    if pending > 0 {
        out.push(make_skip_node(
            node_con,
            node_kind_con,
            node_ty,
            pending,
            pending_span,
        ));
    }
    *elems = out;
}
