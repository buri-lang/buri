//! Type inference and the checking of function bodies.
//!
//! Inference is local to one body, because top-level signatures are mandatory
//! (SPEC 9). Name resolution and inference interleave in a single traversal —
//! the one place Buri gives something up — because resolving `x.f()` needs the
//! receiver's type. What keeps it a traversal rather than a fixpoint is that
//! method resolution needs only the receiver's *head type constructor*, that
//! type information flows outside-in and left-to-right, and that there is no
//! overloading (guides/compile-speed.md).

use crate::compiler::modules::Role;
use crate::compiler::semantics::derived_walk::{self, DerivedWalk};
use crate::compiler::semantics::layered::IdMap;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::resolve::{Bodies, Checker, Sym};
use crate::compiler::semantics::typed;
use crate::compiler::semantics::types::*;
use crate::diagnostics::{Diagnostic, Diagnostics, Span};
use crate::hash::Map as HashMap;
use crate::parsing::flat;
use crate::parsing::tree;
use crate::profile::Tally;

pub fn check_all(c: &mut Checker) {
    // Check struct invariants and function contracts before constants, named
    // contexts, and bodies so every expression marks `needs_verify` whenever it
    // calls a function with `requires` or constructs a struct with invariants.
    // Skip entirely when no own module declares any contract or invariant.
    let base_fns = c.base_fn_count();
    let any_contracts = c
        .own_module_ids()
        .any(|m| c.module(m).ast.tree.has_contracts());
    if any_contracts {
        check_all_struct_invariants(c);
        for fid in c.tables.fns.ids().skip(base_fns) {
            if c.tables.fn_info(fid).has_contracts {
                check_fn_contracts(c, fid);
            }
        }
    }
    // What a base checked is already in the tables this checker started from.
    let (consts, ctx_decls) = c.base_counts();
    // Constants before bodies: a module-level `let` may be referenced from any body.
    for id in c.tables.consts.ids().skip(consts) {
        check_const(c, id);
    }
    check_const_cycles(c, consts);
    for id in c.tables.ctx_decls.ids().skip(ctx_decls) {
        if c.tables.ctx_decl(id).checked.is_none() {
            check_context_decl(c, id, None);
        }
    }
    // Function bodies check independently and in any order
    // (guides/compile-speed.md), which is what lets a scoped analysis check
    // some of them and not others.
    for fid in c.tables.fns.ids() {
        if c.settled_by_base(fid) == Some(true) {
            continue;
        }
        if wanted(c, fid) {
            check_fn(c, fid);
        }
    }
    if any_contracts {
        check_contract_termination(c, base_fns);
        check_refinements(c);
    }
    check_tests(c);
    check_bodies_the_extractor_folds(c);
}

#[cold]
#[inline(never)]
fn check_all_struct_invariants(c: &mut Checker) {
    let mods: Vec<ModuleId> = c
        .own_module_ids()
        .filter(|&m| c.module(m).ast.tree.has_contracts())
        .collect();
    for module in mods {
        let structs: Vec<(String, Vec<tree::Invariant>)> = {
            let m = &c.module(module).ast;
            m.items
                .iter()
                .filter_map(|item| match item {
                    tree::Item::Struct(d) if !d.invariants.is_empty() => Some((
                        m.tree.name(d.name).to_string(),
                        m.tree.list(d.invariants).to_vec(),
                    )),
                    _ => None,
                })
                .collect()
        };
        for (name_text, invs) in structs {
            let con = match c.scopes.get(module).own.get(&name_text) {
                Some(&Sym::Ty(con)) => con,
                _ => continue,
            };
            let ast_mod = &c.loaded.module(module).ast;
            spell_as(ast_mod, || {
                check_struct_invariants_one(c, module, con, &invs)
            });
        }
    }
}

fn check_struct_invariants_one(
    c: &mut Checker,
    module: ModuleId,
    con: TyConId,
    invs: &[tree::Invariant],
) {
    let tc = c.tables.tycon(con);
    let generics: std::sync::Arc<[GenericInfo]> = tc.generics.clone().into();
    let targs: Vec<Ty> = (0..generics.len()).map(|i| Ty::param(i as u32)).collect();
    let self_ty = Ty::con(con, targs);
    let bool_ty = c.tables.prim(Prim::Bool);
    c.self_scope = Some(self_ty);
    let mut inf = Infer::new(c, module, generics, bool_ty);
    inf.self_con = Some(con);
    inf.in_contract = true;
    let _scope = inf.push_scope();
    let self_local = inf.bind_new(Name::new("self"), self_ty, Span::NONE);
    inf.note_capture_risk(self_local, &self_ty);
    let mut clauses = Vec::new();
    let mut transitions = Vec::new();
    for inv in invs {
        inf.in_ensures = inv.is_transition;
        let e = inf.check_expr(inv.expr, Some(&bool_ty));
        inf.in_ensures = false;
        let es = e.span;
        let what = if inv.is_transition {
            "`transition` expects"
        } else {
            "`invariant` expects"
        };
        inf.unify_at(es, &e.ty, &bool_ty, what);
        let clause = typed::ContractClause {
            name: None,
            expr: e,
            span: inv.span,
        };
        if inv.is_transition {
            transitions.push(clause);
        } else {
            clauses.push(clause);
        }
    }
    {
        let mut exprs: Vec<&mut typed::Expr> = clauses
            .iter_mut()
            .chain(transitions.iter_mut())
            .map(|c| &mut c.expr)
            .collect();
        inf.finalize_contract_exprs(&mut exprs);
    }
    let locals = std::mem::take(&mut inf.locals);
    drop(inf);
    c.self_scope = None;
    c.struct_invariants.insert(
        con,
        std::sync::Arc::new(typed::StructInvariants {
            locals,
            self_local,
            clauses,
            transitions,
        }),
    );
}

#[cold]
#[inline(never)]
fn check_fn_contracts(c: &mut Checker, fid: FnId) {
    let module = c.tables.fn_info(fid).module;
    let ast_mod = &c.loaded.module(module).ast;
    spell_as(ast_mod, || check_fn_contracts_one(c, fid));
}

fn check_fn_contracts_one(c: &mut Checker, fid: FnId) {
    let info = c.tables.fn_info(fid);
    let module = info.module;
    let raw: Vec<tree::Contract> = body_ast(c, info.ast)
        .map(|decl| c.tree(module).fn_contracts(decl.contracts).to_vec())
        .unwrap_or_default();
    let is_lemma = info.is_lemma;
    let (self_ty, generics, ret_ty) = (info.self_ty, info.generics.clone(), info.ret);
    let params: Vec<(Name, Ty, Span, ParamRole)> = info
        .params
        .iter()
        .map(|p| (Name::new(&p.name), p.ty, p.span, p.role))
        .collect();
    let bool_ty = c.tables.prim(Prim::Bool);
    c.self_scope = info.head;

    let mut inf = Infer::new(c, module, generics, bool_ty);
    inf.self_con = self_ty;
    inf.in_contract = true;
    let _scope = inf.push_scope();
    inf.params.reserve_exact(params.len());
    for (name, ty, span, role) in params {
        let local = inf.bind_new(name, ty, span);
        inf.params.push(local);
        if role == ParamRole::Ctx {
            inf.effect_locals.insert(local);
        } else {
            inf.note_capture_risk(local, &ty);
        }
    }

    let mut requires = Vec::new();
    let mut ensures = Vec::new();
    let mut on_crash = Vec::new();
    let mut recurses: Option<typed::RecurseClause> = None;
    let mut standalone_decreases = false;
    let mut terminates: Option<typed::ContractClause> = None;
    let mut ret_local: Option<LocalId> = None;

    for clause in raw {
        let clause_name = clause.name.map(|n| inf.c.tree(module).name(n).to_string());
        match clause.kind {
            tree::ContractKind::Requires(e_id) => {
                let e = inf.check_expr(e_id, Some(&bool_ty));
                let es = e.span;
                inf.unify_at(es, &e.ty, &bool_ty, "`requires` expects");
                requires.push(typed::ContractClause {
                    name: clause_name,
                    expr: e,
                    span: clause.span,
                });
            }
            tree::ContractKind::Ensures(e_id) => {
                let r_local =
                    *ret_local.get_or_insert_with(|| inf.new_local("return", ret_ty, clause.span));
                let ens_scope = inf.push_scope();
                inf.bind("return", r_local);
                inf.in_ensures = true;
                let e = inf.check_expr(e_id, Some(&bool_ty));
                inf.in_ensures = false;
                inf.pop_scope(ens_scope);
                let es = e.span;
                inf.unify_at(es, &e.ty, &bool_ty, "`ensures` expects");
                ensures.push(typed::ContractClause {
                    name: clause_name,
                    expr: e,
                    span: clause.span,
                });
            }
            tree::ContractKind::Decreases(e_id) => {
                let e = inf.check_expr(e_id, None);
                if recurses.is_some() {
                    inf.c
                        .templated("unpaired-termination-clause", clause.span)
                        .bind("have", "decreases")
                        .bind("missing", "terminates")
                        .fix("keep a single termination clause on the function");
                } else {
                    standalone_decreases = true;
                    recurses = Some(typed::RecurseClause {
                        name: clause_name,
                        expr: e,
                        dir: tree::RecurseDir::Decreases,
                        span: clause.span,
                    });
                }
            }
            tree::ContractKind::OnCrash(e_id) => {
                inf.in_ensures = true;
                let e = inf.check_expr(e_id, Some(&bool_ty));
                inf.in_ensures = false;
                let es = e.span;
                inf.unify_at(es, &e.ty, &bool_ty, "`onCrash` expects");
                on_crash.push(typed::ContractClause {
                    name: clause_name,
                    expr: e,
                    span: clause.span,
                });
            }
            tree::ContractKind::Recurses { expr: e_id, dir } => {
                let e = inf.check_expr(e_id, None);
                if recurses.is_some() {
                    inf.c
                        .templated("unpaired-termination-clause", clause.span)
                        .bind("have", "recurses")
                        .bind("missing", "terminates")
                        .fix("keep a single `recurses`/`terminates` pair on the function");
                } else {
                    recurses = Some(typed::RecurseClause {
                        name: clause_name,
                        expr: e,
                        dir,
                        span: clause.span,
                    });
                }
            }
            tree::ContractKind::Terminates(e_id) => {
                let e = inf.check_expr(e_id, Some(&bool_ty));
                let es = e.span;
                inf.unify_at(es, &e.ty, &bool_ty, "`terminates` expects");
                if terminates.is_some() {
                    inf.c
                        .templated("unpaired-termination-clause", clause.span)
                        .bind("have", "terminates")
                        .bind("missing", "recurses")
                        .fix("keep a single `recurses`/`terminates` pair on the function");
                } else {
                    terminates = Some(typed::ContractClause {
                        name: clause_name,
                        expr: e,
                        span: clause.span,
                    });
                }
            }
        }
    }

    match (&recurses, &terminates) {
        (Some(r), None)
            if !(standalone_decreases || (is_lemma && r.dir == tree::RecurseDir::Decreases)) =>
        {
            inf.c
                .templated("unpaired-termination-clause", r.span)
                .bind("have", "recurses")
                .bind("missing", "terminates");
        }
        (None, Some(t)) => {
            inf.c
                .templated("unpaired-termination-clause", t.span)
                .bind("have", "terminates")
                .bind("missing", "recurses");
        }
        _ => {}
    }

    {
        let mut exprs: Vec<&mut typed::Expr> = requires
            .iter_mut()
            .chain(ensures.iter_mut())
            .chain(on_crash.iter_mut())
            .chain(terminates.iter_mut())
            .map(|c| &mut c.expr)
            .chain(recurses.iter_mut().map(|r| &mut r.expr))
            .collect();
        inf.finalize_contract_exprs(&mut exprs);
    }
    if let Some(r) = &recurses {
        let is_int = matches!(
            r.expr.ty.kind(),
            TyKind::Con(con, _) if matches!(inf.c.tables.tycon(*con).def, TyDef::Prim(p) if p.is_integer())
        );
        if !r.expr.ty.is_error() && !is_int {
            let int_ty = inf.prim(Prim::I64);
            inf.unify_at(
                r.expr.span,
                &r.expr.ty,
                &int_ty,
                "`recurses` expects an integer",
            );
        }
    }
    let locals = std::mem::take(&mut inf.locals);
    let bound_params = std::mem::take(&mut inf.params);
    drop(inf);
    c.self_scope = None;

    if !requires.is_empty() {
        c.tables.fn_info_mut(fid).has_requires = true;
    }
    c.fn_contracts.insert(
        fid,
        std::sync::Arc::new(typed::FnContracts {
            locals,
            params: bound_params,
            ret_local,
            requires,
            ensures,
            on_crash,
            recurses,
            terminates,
        }),
    );
}

/// Pure functions reachable from a contract must terminate: every direct
/// self-recursion must either be structurally recursive (strictly shrinking a
/// fixed parameter position on every recursive call) or carry a
/// `recurses`/`terminates` pair, and mutual recursion cycles are rejected.
#[cold]
#[inline(never)]
fn check_contract_termination(c: &mut Checker, base_fns: usize) {
    let mut called: Vec<(FnId, Span)> = Vec::new();
    let visit = |e: &typed::Expr, out: &mut Vec<(FnId, Span)>| {
        typed::walk(e, &mut |node| {
            if let typed::ExprKind::CallFn { func, .. } = &node.kind {
                out.push((func.id, node.span));
            }
        });
    };
    for (_, contracts) in c.fn_contracts.iter_from(base_fns) {
        for cl in &contracts.requires {
            visit(&cl.expr, &mut called);
        }
        for cl in &contracts.ensures {
            visit(&cl.expr, &mut called);
        }
        contracts
            .recurses
            .iter()
            .for_each(|r| visit(&r.expr, &mut called));
        contracts
            .terminates
            .iter()
            .for_each(|t| visit(&t.expr, &mut called));
    }
    for (_, invs) in c.struct_invariants.iter() {
        for cl in &invs.clauses {
            visit(&cl.expr, &mut called);
        }
    }
    let mut cache: HashMap<FnId, bool> = HashMap::default();
    for (callee, span) in called {
        let mut stack: Vec<FnId> = Vec::new();
        if let Some(offender) = find_non_terminating(c, callee, &mut stack, &mut cache) {
            let name = c.tables.fn_info(offender).name.clone();
            c.templated("non-terminating-in-contract", span)
                .bind("name", name);
        }
    }
}

#[cold]
#[inline(never)]
fn find_non_terminating(
    c: &Checker,
    fid: FnId,
    stack: &mut Vec<FnId>,
    cache: &mut HashMap<FnId, bool>,
) -> Option<FnId> {
    if cache.get(&fid) == Some(&true) {
        return None;
    }
    // Standard collection lookup helpers (`core/map`, `core/set`) terminate by
    // construction (linear probing over a finite table with load factor <= 3/4).
    let module = c.tables.fn_info(fid).module;
    if c.loaded.find("core/map") == Some(module) || c.loaded.find("core/set") == Some(module) {
        cache.insert(fid, true);
        return None;
    }
    let body = c.bodies.get(&fid)?;
    let has_clauses = c
        .fn_contracts
        .get(&fid)
        .is_some_and(|fc| fc.recurses.is_some() && fc.terminates.is_some());
    let mut callees: Vec<FnId> = Vec::new();
    let mut direct_self = false;
    typed::walk(&body.expr, &mut |e| {
        if let typed::ExprKind::CallFn { func, .. } = &e.kind {
            if func.id == fid {
                direct_self = true;
            } else {
                callees.push(func.id);
            }
        }
    });
    if direct_self && !has_clauses && !is_structurally_recursive(fid, body) {
        return Some(fid);
    }
    stack.push(fid);
    for next in callees {
        if stack.contains(&next) {
            stack.pop();
            return Some(fid);
        }
        if let Some(bad) = find_non_terminating(c, next, stack, cache) {
            stack.pop();
            return Some(bad);
        }
    }
    stack.pop();
    cache.insert(fid, true);
    None
}

/// Conservative structural recursion check: there exists a fixed parameter
/// position `i` such that every direct self-call passes at position `i` a
/// strict sub-binding extracted by matching on parameter `i` (enum variant
/// payload, struct/tuple field, or non-empty array rest pattern).
#[cold]
#[inline(never)]
fn is_structurally_recursive(fid: FnId, body: &typed::Body) -> bool {
    let param_pos: HashMap<LocalId, usize> = body
        .params
        .iter()
        .enumerate()
        .map(|(i, &l)| (l, i))
        .collect();
    let mut sub_of: HashMap<LocalId, usize> = HashMap::default();
    fn collect_subs(
        expr: &typed::Expr,
        param_pos: &HashMap<LocalId, usize>,
        sub_of: &mut HashMap<LocalId, usize>,
    ) {
        if let typed::ExprKind::Match { scrutinee, arms } = &expr.kind {
            if let typed::ExprKind::Local(l) = scrutinee.kind {
                if let Some(&pos) = param_pos.get(&l).or_else(|| sub_of.get(&l)) {
                    for arm in arms {
                        collect_pat_subs(&arm.pattern, pos, sub_of, false);
                    }
                }
            }
        }
        typed::children(expr, &mut |child| collect_subs(child, param_pos, sub_of));
    }
    fn collect_pat_subs(
        pat: &typed::Pattern,
        pos: usize,
        sub_of: &mut HashMap<LocalId, usize>,
        inside_ctor: bool,
    ) {
        match &pat.kind {
            typed::PatKind::Bind { local: l, sub } => {
                if inside_ctor {
                    sub_of.insert(*l, pos);
                }
                sub.iter()
                    .for_each(|inner| collect_pat_subs(inner, pos, sub_of, inside_ctor));
            }
            typed::PatKind::Variant { fields, .. } | typed::PatKind::Struct { fields, .. } => {
                for f in fields {
                    collect_pat_subs(&f.pattern, pos, sub_of, true);
                }
            }
            typed::PatKind::Tuple(elems) => {
                for e in elems {
                    collect_pat_subs(e, pos, sub_of, true);
                }
            }
            typed::PatKind::Array { elems, rest, .. } => {
                for e in elems {
                    collect_pat_subs(e, pos, sub_of, true);
                }
                if let typed::ArrayRest::Bound(r) = rest {
                    if !elems.is_empty() {
                        sub_of.insert(*r, pos);
                    }
                }
            }
            typed::PatKind::Or(alts) => {
                for a in alts {
                    collect_pat_subs(a, pos, sub_of, inside_ctor);
                }
            }
            _ => {}
        }
    }
    collect_subs(&body.expr, &param_pos, &mut sub_of);
    if sub_of.is_empty() {
        return false;
    }
    let mut self_calls: Vec<&[typed::Expr]> = Vec::new();
    typed::walk(&body.expr, &mut |e| {
        if let typed::ExprKind::CallFn { func, args } = &e.kind {
            if func.id == fid {
                self_calls.push(args);
            }
        }
    });
    (0..body.params.len()).any(|pos| {
        self_calls.iter().all(|args| {
            matches!(
                args.get(pos).map(|a| &a.kind),
                Some(typed::ExprKind::Local(l)) if sub_of.get(l) == Some(&pos)
            )
        })
    })
}

/// Whether this analysis was asked for this function's body.
pub(crate) fn wanted(c: &Checker, fid: FnId) -> bool {
    match &c.wanted {
        Bodies::All => true,
        Bodies::In(_) => c
            .file_of(c.tables.fn_info(fid).ast)
            .is_some_and(|f| c.wants_file(f)),
    }
}

/// The bodies a scoped analysis did not ask for but cannot do without: the
/// pure functions static style extraction inlines.
///
/// `styles::run` folds a `Style` by inlining the pure calls under it, so a
/// `let cardStyle: Style = .Group([..., .BorderColor(Token.Edge.color())])`
/// needs `Token::color`'s body — which is in another file. Without it the fold
/// gives up, the literal degrades to the runtime tier, and an `On` or an `At`
/// beneath it is *rejected* — so the open file would be checked differently
/// from the way a whole-closure run checks it. That is the one cross-body
/// dependency in the front end, and this is where it is paid: the transitive
/// pure callees of what the extractor will actually walk, and nothing else.
///
/// Nothing here is reported. These bodies belong to files this analysis was
/// not asked about, and a diagnostic in one of them is the other file's to
/// publish.
fn check_bodies_the_extractor_folds(c: &mut Checker) {
    let Bodies::In(files) = c.wanted.clone() else {
        return;
    };
    // No `ui/style` in the closure is no extraction, and then no fold.
    if c.loaded.find("ui/style").is_none() {
        return;
    }
    let mut queue = Vec::new();
    for (id, body) in &c.bodies {
        if files.contains(&c.tables.fn_info(id).span.file) {
            callees_of(&body.expr, &mut queue);
        }
    }
    for (id, expr) in &c.const_values {
        if files.contains(&c.tables.const_(id).span.file) {
            callees_of(expr, &mut queue);
        }
    }

    let mut aside = Diagnostics::new();
    std::mem::swap(c.diags, &mut aside);
    let mut seen: std::collections::HashSet<FnId> = std::collections::HashSet::new();
    while let Some(id) = queue.pop() {
        // One already seen or checked is not followed again, nor is one a
        // fold can't inline, nor one with no body to follow.
        let fresh = seen.insert(id)
            && !c.bodies.contains_key(&id)
            && crate::compiler::semantics::consteval::is_inlinable(&c.tables, id);
        let Some(body) = fresh.then(|| check_fn(c, id)).flatten() else {
            continue;
        };
        callees_of(&body.expr, &mut queue);
    }
    std::mem::swap(c.diags, &mut aside);
}

/// Every function named by a direct call or used as a value, anywhere under
/// this expression.
fn callees_of(e: &typed::Expr, out: &mut Vec<FnId>) {
    typed::walk(e, &mut |x| {
        let callee = match &x.kind {
            typed::ExprKind::CallFn { func, .. } | typed::ExprKind::FnRef(func) => func,
            _ => return,
        };
        out.push(callee.id);
    });
}

/// The declaration a function was written as. Borrowed from the loaded
/// modules — `'a`, not the checker — so that checking a body does not begin by
/// copying it. Every function in the compilation passed through here, so the
/// copy was one deep clone of every body in the standard library and the
/// repository, per analysis.
fn body_ast<'a>(c: &Checker<'a>, r: AstRef) -> Option<&'a tree::FnDecl> {
    match r {
        AstRef::Builtin => None,
        AstRef::Item { module, item } => match c.module(module).ast.items.get(item as usize)? {
            tree::Item::Fn(d) => Some(d),
            _ => None,
        },
        AstRef::Method { module, item, sub } => {
            match c.module(module).ast.items.get(item as usize)? {
                tree::Item::Impl(d) => c.module(module).ast.tree.list(d.methods).get(sub as usize),
                _ => None,
            }
        }
    }
}

/// Checks a function's body, and answers it: `None` for one without.
fn check_fn(c: &mut Checker, fid: FnId) -> Option<std::sync::Arc<typed::Body>> {
    let loaded = c.loaded;
    let module = &loaded.module(c.tables.fn_info(fid).module).ast;
    spell_as(module, || check_fn_body(c, fid))
}

/// [`check_fn`], with the body's module's spelling in force.
fn check_fn_body(c: &mut Checker, fid: FnId) -> Option<std::sync::Arc<typed::Body>> {
    let info = c.tables.fn_info(fid);
    let decl = body_ast(c, info.ast)?;
    let body = decl.body?;

    // A method supplied to an `effect` impl is where that effect's operation is
    // implemented, so it is the one body outside the standard library that may
    // still call an effect method on a value (`report_effect_method`).
    let in_effect_impl = info
        .impl_of
        .is_some_and(|(tid, _)| c.tables.trait_(tid).is_effect);
    // An entry builds its own context, and there may be several: a page's
    // `main` and a worker's `fetch` out of one `main.buri`. The table the
    // resolver filled says which exported functions those are.
    let in_main = c.module(info.module).role == Role::Entry
        && info.exported
        && c.entry_points.contains(&(info.module, info.name.clone()))
        && c.module_entries
            .get(&info.module)
            .and_then(|m| m.get(&info.name))
            == Some(&fid);
    // The parts the body is checked against, copied once: the checker is
    // borrowed mutably from here on, and the declaration lives in its tables.
    let (module, self_ty, generics, expected, has_contracts, is_lemma) = (
        info.module,
        info.self_ty,
        info.generics.clone(),
        info.ret,
        info.has_contracts,
        info.is_lemma,
    );
    let params: Vec<(Name, Ty, Span, ParamRole)> = info
        .params
        .iter()
        .map(|p| (Name::new(&p.name), p.ty, p.span, p.role))
        .collect();
    // `Self` in a method's body names its `impl`'s head, as in its signature.
    c.self_scope = info.head;

    let mut inf = Infer::new(c, module, generics, expected);
    inf.self_con = self_ty;
    inf.in_effect_impl = in_effect_impl;
    inf.in_main = in_main;
    inf.needs_verify = has_contracts
        || is_lemma
        || (!inf.c.struct_invariants.is_empty()
            && (params.iter().any(|(_, ty, _, _)| {
                matches!(
                    ty.kind(),
                    TyKind::Con(con, _) if inf.c.tables.tycon(*con).has_invariant
                )
            }) || matches!(
                expected.kind(),
                TyKind::Con(con, _) if inf.c.tables.tycon(*con).has_invariant
                    || matches!(&inf.c.tables.tycon(*con).def, TyDef::Struct { fields, .. } if fields.iter().any(|f| {
                        matches!(f.ty.kind(), TyKind::Con(mc, [_, vt]) if inf.c.tables.tycon(*mc).name == "Map" && matches!(vt.kind(), TyKind::Con(vc, _) if inf.c.tables.tycon(*vc).has_invariant))
                    }))
            )));
    let _body = inf.push_scope();
    inf.params.reserve_exact(params.len());
    for (name, ty, span, role) in params {
        let local = inf.bind_new(name, ty, span);
        inf.params.push(local);
        // The capture rule is scoped to *effect-carrying* values (SPEC 10.6).
        // `ctx` is one by construction — the `ctx` rule admits nothing else
        // there — but `self` is whatever the receiver type is, and an ordinary
        // struct's methods must still be able to write `fn(x) => x > self.n`.
        // So `self` is gated on its type, exactly as a normal parameter is in
        // `check_ctx_rule`.
        if role == ParamRole::Ctx {
            inf.effect_locals.insert(local);
        } else {
            inf.note_capture_risk(local, &ty);
        }
    }
    let body_span = inf.t.block_span(body);
    let expr = inf.check_block(body, Some(&expected));
    inf.unify_at(
        body_span,
        &expr.ty,
        &expected,
        "the declared return type is",
    );
    let mut hir_body = inf.finish(expr);
    let t = c.tree(module);
    hir_body.bounds_written = t
        .list(decl.generics)
        .iter()
        .map(|g| {
            t.type_list(g.bounds)
                .iter()
                .map(|b| t.type_span(*b))
                .collect()
        })
        .collect();
    let hir_body = std::sync::Arc::new(hir_body);
    c.bodies.insert(fid, std::sync::Arc::clone(&hir_body));
    Some(hir_body)
}

fn check_const(c: &mut Checker, cid: ConstId) {
    let loaded = c.loaded;
    let module = &loaded.module(c.tables.const_(cid).module).ast;
    spell_as(module, || check_const_body(c, cid));
}

/// [`check_const`], with the constant's module's spelling in force.
fn check_const_body(c: &mut Checker, cid: ConstId) {
    let info = c.tables.const_(cid).clone();
    let mut inf = Infer::new(c, info.module, Default::default(), info.ty);
    let _body = inf.push_scope();
    let ty = info.ty;
    let value_span = inf.t.span(info.value);
    let value = inf.check_expr(info.value, Some(&ty));
    inf.unify_at(value_span, &value.ty, &ty, "the declared type is");
    let body = inf.finish(value);
    c.tables.const_mut(cid).needs_verify = body.needs_verify;
    c.const_values.insert(cid, body.expr);
    c.const_locals.insert(cid, body.locals);
}

/// A constant is substituted wherever it's used, so one whose initializer
/// reaches itself never finishes expanding. Each cycle is reported once, at
/// the constant it starts from. A base's constants can't name these, so only
/// this checker's own are walked.
fn check_const_cycles(c: &mut Checker, from: usize) {
    let refs: IdMap<ConstId, Vec<ConstId>> = c
        .const_values
        .iter_from(from)
        .map(|(id, value)| {
            let mut out = Vec::new();
            typed::walk(value, &mut |e| {
                if let typed::ExprKind::Const(to) = e.kind {
                    out.push(to);
                }
            });
            (id, out)
        })
        .collect();
    let mut state = IdMap::default();
    let mut cycles = Vec::new();
    for start in refs.keys() {
        const_cycles_from(start, &refs, &mut state, &mut Vec::new(), &mut cycles);
    }
    for (first, cycle) in cycles {
        let names: Vec<String> = cycle
            .iter()
            .chain([&first])
            .map(|&id| format!("`{}`", c.tables.const_(id).name))
            .collect();
        let at = c.tables.const_(first).span;
        c.diags.push(
            Diagnostic::templated("circular-constant", at).with_bind("cycle", names.join(" -> ")),
        );
    }
}

#[derive(Clone, Copy, Default)]
enum Visit {
    #[default]
    New,
    Open,
    Done,
}

/// A depth-first walk of the constants `at` reaches, recording every cycle it
/// closes as the constant it closes at and the path round it from there. A
/// base's constants have no `refs`: they can't name these.
fn const_cycles_from(
    at: ConstId,
    refs: &IdMap<ConstId, Vec<ConstId>>,
    state: &mut IdMap<ConstId, Visit>,
    path: &mut Vec<ConstId>,
    cycles: &mut Vec<(ConstId, Vec<ConstId>)>,
) {
    let here = state.get_or_default(at);
    match *here {
        Visit::New => *here = Visit::Open,
        Visit::Open => {
            cycles.push((at, path.iter().copied().skip_while(|&p| p != at).collect()));
            return;
        }
        Visit::Done => return,
    }
    path.push(at);
    for &next in refs.get(&at).into_iter().flatten() {
        const_cycles_from(next, refs, state, path, cycles);
    }
    path.pop();
    *state.get_or_default(at) = Visit::Done;
}

/// The checked form of the `context` declaration a use at `at` names, checking
/// it first if checking has not reached it.
///
/// That is what makes the order the ids were minted in stop mattering: a
/// declaration built from another reads the base's recorded type, and the
/// minting order is the order the modules were discovered in — so
/// `context Fixture { ..Base() }` in a file that is the first in its package to
/// import the module `Base` comes from used to be checked *before* `Base` was,
/// and quietly kept only the bindings it wrote itself. Every use of it then
/// failed `missing-impl` for an effect the spread was supposed to supply.
///
/// `None` when the declaration is still being checked: the use is inside its
/// own construction, directly (`context A { ..A() }`) or through others, and
/// this reports the cycle.
pub(super) fn context_checked(
    c: &mut Checker,
    id: ContextDeclId,
    at: Span,
) -> Option<CheckedContext> {
    if let Some(done) = c.tables.ctx_decl(id).checked {
        return Some(done);
    }
    match c.ctx_decls_open.iter().position(|(open, _)| *open == id) {
        Some(from) => {
            report_context_cycle(c, from, at);
            None
        }
        None => Some(check_context_decl(c, id, Some(at))),
    }
}

/// Reports the use at `at`, inside the innermost declaration being checked,
/// that names `ctx_decls_open[from]`. The cycle starts at the declaration the
/// use is in, since that is where the diagnostic points. Every other use on
/// the cycle gets a secondary span.
fn report_context_cycle(c: &mut Checker, from: usize, at: Span) {
    let open = c.ctx_decls_open.get(from..).unwrap_or_default();
    let name = |id: ContextDeclId| format!("`{}`", c.tables.ctx_decl(id).name);
    let cycle: Vec<String> = open
        .last()
        .into_iter()
        .chain(open)
        .map(|(id, _)| name(*id))
        .collect();
    // The first declaration on the stack is the only one no use there asked
    // for, so every other one carries the use, in the one before it.
    let uses: Vec<(Span, String)> = open
        .iter()
        .skip(1)
        .filter_map(|(id, used)| used.map(|span| (span, name(*id))))
        .map(|(span, n)| (span, format!("{n}, next on the cycle, is built here")))
        .collect();
    let d = c
        .templated("circular-context", at)
        .bind("cycle", cycle.join(" -> "));
    for (span, label) in uses {
        d.secondary_span(span, label);
    }
}

/// Checks one `context` declaration nothing has checked yet, asked for by the
/// use at `from` or, for `None`, by the loop in [`check_all`].
fn check_context_decl(c: &mut Checker, id: ContextDeclId, from: Option<Span>) -> CheckedContext {
    let loaded = c.loaded;
    let module = &loaded.module(c.tables.ctx_decl(id).module).ast;
    spell_as(module, || check_context_decl_body(c, id, from))
}

/// [`check_context_decl`], with the declaration's module's spelling in force.
fn check_context_decl_body(
    c: &mut Checker,
    id: ContextDeclId,
    from: Option<Span>,
) -> CheckedContext {
    c.ctx_decls_open.push((id, from));
    let info = c.tables.ctx_decl(id).clone();
    let mut inf = Infer::new(c, info.module, Default::default(), Ty::UNIT);
    inf.in_main = true;
    let _body = inf.push_scope();
    let (expr, ty) = inf.check_context_body(info.body, info.decl_span);
    let body = inf.finish(expr);
    // A named context is constructed by calling it, and each call builds a
    // fresh one, so the declaration becomes a nullary function.
    let ret = body.expr.ty;
    let ctor = c.tables.add_fn(FnInfo {
        name: info.name.clone(),
        module: info.module,
        generics: Default::default(),
        params: Vec::new(),
        ret,
        exported: info.exported,
        span: info.span,
        self_ty: None,
        head: None,
        impl_of: None,
        ast: AstRef::Builtin,
        intrinsic: false,
        has_contracts: false,
        has_requires: false,
        is_lemma: false,
    });
    let checked = CheckedContext { ty, ctor };
    c.tables.ctx_decl_mut(id).checked = Some(checked);
    c.bodies.insert(ctor, std::sync::Arc::new(body));
    c.ctx_decls_open.pop();
    checked
}

fn check_tests(c: &mut Checker) {
    let mut cases = Vec::new();
    for module in c.loaded.modules.ids() {
        if c.module(module).role != Role::TestSource {
            continue;
        }
        let items = &c.module(module).ast.items;
        for (index, item) in items.iter().enumerate() {
            let tree::Item::Test(t) = item else { continue };
            // A test takes no parameters and returns nothing: it passes unless
            // an assertion in it fails.
            let fid = c.tables.add_fn(FnInfo {
                name: format!("test#{}", cases.len()),
                module,
                generics: Default::default(),
                params: Vec::new(),
                ret: Ty::UNIT,
                exported: false,
                span: t.span,
                self_ty: None,
                head: None,
                impl_of: None,
                ast: AstRef::Item {
                    module,
                    item: index as u32,
                },
                intrinsic: false,
                has_contracts: false,
                has_requires: false,
                is_lemma: false,
            });
            // The case is registered whatever this analysis was asked for, so
            // that `Checked::tests` — and the ids everything after it counts
            // from — do not move with the selection. Only the body is scoped.
            if c.wants_file(c.module(module).file) {
                let loaded = c.loaded;
                let body = spell_as(&loaded.module(module).ast, || {
                    let mut inf = Infer::new(c, module, Default::default(), Ty::UNIT);
                    inf.in_main = true;
                    inf.in_test_body = true;
                    let _body = inf.push_scope();
                    let expr = inf.check_block(t.body, None);
                    inf.finish(expr)
                });
                c.bodies.insert(fid, std::sync::Arc::new(body));
            }
            cases.push(crate::compiler::semantics::resolve::TestCase {
                name: t.name.clone(),
                module,
                func: fid,
                span: t.span,
            });
        }
    }
    c.tests = cases;
}

#[cold]
#[inline(never)]
fn check_refinements(c: &mut Checker) {
    let mods: Vec<ModuleId> = c
        .own_module_ids()
        .filter(|&m| c.module(m).ast.tree.has_contracts())
        .collect();
    for module in mods {
        let decls: Vec<tree::RefinementDecl> = {
            let m = &c.module(module).ast;
            m.items
                .iter()
                .filter_map(|item| match item {
                    tree::Item::Refinement(d) => Some(d.clone()),
                    _ => None,
                })
                .collect()
        };
        for decl in decls {
            let ast_mod = &c.loaded.module(module).ast;
            spell_as(ast_mod, || check_refinement_one(c, module, &decl));
        }
    }
}

fn check_refinement_one(c: &mut Checker, module: ModuleId, decl: &tree::RefinementDecl) {
    let (ref_name, raw_generics, raw_clauses) = {
        let t = c.tree(module);
        (
            t.name(decl.name).to_string(),
            t.list(decl.generics).to_vec(),
            t.list(decl.clauses).to_vec(),
        )
    };
    let generics: std::sync::Arc<[GenericInfo]> =
        c.elaborate_generics(module, &raw_generics).into();
    let bool_ty = c.tables.prim(Prim::Bool);

    // 1. Check `project` clause (if present).
    let mut project: Option<typed::RefinementProject> = None;
    let mut project_fn_ty: Option<Ty> = None;
    for clause in &raw_clauses {
        if let tree::RefinementClauseKind::Project { params, ret, body } = clause.kind {
            let raw_params: Vec<tree::Param> = c.tree(module).list(params).to_vec();
            let mut param_info: Vec<(Name, Ty, Span, bool)> = Vec::with_capacity(raw_params.len());
            for p in &raw_params {
                let pname = c.tree(module).name(p.name).to_string();
                let is_ctx = pname == "ctx";
                let ty = p
                    .written_type()
                    .map_or(Ty::ERROR, |ty| c.elaborate(module, &generics, ty));
                param_info.push((Name::new(&pname), ty, p.span, is_ctx));
            }
            let abstract_ty = c.elaborate(module, &generics, ret);
            let state_param = param_info
                .iter()
                .position(|(_, ty, _, is_ctx)| {
                    !*is_ctx && !c.tables.is_effect_carrying(ty, &generics)
                })
                .unwrap_or_else(|| param_info.len().saturating_sub(1));
            let concrete_ty = param_info
                .get(state_param)
                .map(|(_, ty, _, _)| *ty)
                .unwrap_or(Ty::ERROR);
            let param_tys: Vec<Ty> = param_info.iter().map(|(_, ty, _, _)| *ty).collect();
            project_fn_ty = Some(Ty::func(param_tys, abstract_ty));

            let mut inf = Infer::new(c, module, generics.clone(), abstract_ty);
            let _scope = inf.push_scope();
            let mut param_locals = Vec::with_capacity(param_info.len());
            for (name, ty, span, _) in param_info {
                let local = inf.bind_new(name, ty, span);
                inf.note_capture_risk(local, &ty);
                param_locals.push(local);
            }
            let mut body_expr = inf.check_block(body, Some(&abstract_ty));
            let bspan = body_expr.span;
            inf.unify_at(bspan, &body_expr.ty, &abstract_ty, "`project` body expects");
            inf.finalize_contract_exprs(&mut [&mut body_expr]);
            let locals = std::mem::take(&mut inf.locals);
            drop(inf);

            project = Some(typed::RefinementProject {
                locals,
                params: param_locals,
                state_param,
                concrete_ty,
                abstract_ty,
                body: body_expr,
                span: clause.span,
            });
            break;
        }
    }

    let concrete_ty = project.as_ref().map(|p| p.concrete_ty);
    let abstract_ty = project.as_ref().map(|p| p.abstract_ty);

    // 2. Check each `init`, `step`, and `internal` clause.
    let mut obligations = Vec::new();
    for clause in &raw_clauses {
        match &clause.kind {
            tree::RefinementClauseKind::Project { .. } => {}
            tree::RefinementClauseKind::Init {
                name,
                params,
                requires,
                goal,
            }
            | tree::RefinementClauseKind::Step {
                name,
                params,
                requires,
                goal,
            } => {
                let is_init = matches!(clause.kind, tree::RefinementClauseKind::Init { .. });
                let (cname, raw_params, raw_reqs) = {
                    let t = c.tree(module);
                    (
                        t.name(*name).to_string(),
                        t.list(*params).to_vec(),
                        t.list(*requires).to_vec(),
                    )
                };
                let mut param_info = Vec::with_capacity(raw_params.len());
                for p in &raw_params {
                    let pname = c.tree(module).name(p.name).to_string();
                    let ty = p
                        .written_type()
                        .map_or(Ty::ERROR, |ty| c.elaborate(module, &generics, ty));
                    param_info.push((Name::new(&pname), ty, p.span));
                }

                let mut inf = Infer::new(c, module, generics.clone(), bool_ty);
                let _scope = inf.push_scope();
                let project_local =
                    project_fn_ty.map(|fty| inf.bind_new(Name::new("project"), fty, Span::NONE));
                let mut param_locals = Vec::with_capacity(param_info.len());
                for (pname, ty, span) in param_info {
                    let local = inf.bind_new(pname, ty, span);
                    inf.note_capture_risk(local, &ty);
                    param_locals.push(local);
                }
                let mut checked_reqs = Vec::with_capacity(raw_reqs.len());
                for &req_id in &raw_reqs {
                    let e = inf.check_expr(req_id, Some(&bool_ty));
                    let es = e.span;
                    inf.unify_at(es, &e.ty, &bool_ty, "`requires` expects");
                    checked_reqs.push(typed::ContractClause {
                        name: None,
                        expr: e,
                        span: es,
                    });
                }

                let kind = match goal {
                    tree::RefinementGoal::MapsTo {
                        concrete,
                        abstract_,
                    } => {
                        let mut c_expr = inf.check_expr(*concrete, None);
                        let mut a_expr = inf.check_expr(*abstract_, None);
                        if let (Some(cty), Some(aty)) = (concrete_ty, abstract_ty) {
                            let cr = inf.resolve(&c_expr.ty);
                            let ar = inf.resolve(&a_expr.ty);
                            if let (TyKind::Tuple(cs), TyKind::Tuple(as_)) = (cr.kind(), ar.kind())
                            {
                                if let ([c0, c1], [a0, a1]) = (&**cs, &**as_) {
                                    let c0 = *c0;
                                    let c1 = *c1;
                                    let a0 = *a0;
                                    let a1 = *a1;
                                    inf.unify_at(
                                        c_expr.span,
                                        &c0,
                                        &cty,
                                        "refinement concrete state expects",
                                    );
                                    inf.unify_at(
                                        a_expr.span,
                                        &a0,
                                        &aty,
                                        "refinement abstract state expects",
                                    );
                                    inf.unify_at(
                                        c_expr.span,
                                        &c1,
                                        &a1,
                                        "refinement observable output expects",
                                    );
                                }
                            } else {
                                inf.unify_at(
                                    c_expr.span,
                                    &cr,
                                    &cty,
                                    "refinement concrete state expects",
                                );
                                inf.unify_at(
                                    a_expr.span,
                                    &ar,
                                    &aty,
                                    "refinement abstract state expects",
                                );
                            }
                        }
                        let mut exprs: Vec<&mut typed::Expr> =
                            checked_reqs.iter_mut().map(|r| &mut r.expr).collect();
                        exprs.push(&mut c_expr);
                        exprs.push(&mut a_expr);
                        inf.finalize_contract_exprs(&mut exprs);
                        if is_init {
                            typed::RefinementObligationKind::InitMapsTo {
                                concrete: c_expr,
                                abstract_: a_expr,
                            }
                        } else {
                            typed::RefinementObligationKind::StepMapsTo {
                                concrete: c_expr,
                                abstract_: a_expr,
                            }
                        }
                    }
                    tree::RefinementGoal::Ensures(pred) => {
                        let mut p_expr = inf.check_expr(*pred, Some(&bool_ty));
                        let ps = p_expr.span;
                        inf.unify_at(ps, &p_expr.ty, &bool_ty, "refinement `ensures` expects");
                        let mut exprs: Vec<&mut typed::Expr> =
                            checked_reqs.iter_mut().map(|r| &mut r.expr).collect();
                        exprs.push(&mut p_expr);
                        inf.finalize_contract_exprs(&mut exprs);
                        if is_init {
                            typed::RefinementObligationKind::InitEnsures { pred: p_expr }
                        } else {
                            typed::RefinementObligationKind::StepEnsures { pred: p_expr }
                        }
                    }
                };
                let locals = std::mem::take(&mut inf.locals);
                drop(inf);
                obligations.push(typed::RefinementObligation {
                    name: cname,
                    span: clause.span,
                    locals,
                    params: param_locals,
                    project_local,
                    requires: checked_reqs,
                    kind,
                });
            }
            tree::RefinementClauseKind::Internal {
                name,
                params,
                requires,
                decreases,
                concrete,
            } => {
                let (cname, raw_params, raw_reqs) = {
                    let t = c.tree(module);
                    (
                        t.name(*name).to_string(),
                        t.list(*params).to_vec(),
                        t.list(*requires).to_vec(),
                    )
                };
                let mut param_info = Vec::with_capacity(raw_params.len());
                for p in &raw_params {
                    let pname = c.tree(module).name(p.name).to_string();
                    let is_ctx = pname == "ctx";
                    let ty = p
                        .written_type()
                        .map_or(Ty::ERROR, |ty| c.elaborate(module, &generics, ty));
                    param_info.push((Name::new(&pname), ty, p.span, is_ctx));
                }
                let state_param = concrete_ty
                    .and_then(|cty| param_info.iter().position(|(_, ty, _, _)| *ty == cty))
                    .or_else(|| {
                        param_info.iter().position(|(_, ty, _, is_ctx)| {
                            !*is_ctx && !c.tables.is_effect_carrying(ty, &generics)
                        })
                    })
                    .unwrap_or_else(|| param_info.len().saturating_sub(1));

                let mut inf = Infer::new(c, module, generics.clone(), bool_ty);
                let _scope = inf.push_scope();
                let project_local =
                    project_fn_ty.map(|fty| inf.bind_new(Name::new("project"), fty, Span::NONE));
                let mut param_locals = Vec::with_capacity(param_info.len());
                for (pname, ty, span, _) in param_info {
                    let local = inf.bind_new(pname, ty, span);
                    inf.note_capture_risk(local, &ty);
                    param_locals.push(local);
                }
                let mut checked_reqs = Vec::with_capacity(raw_reqs.len());
                for &req_id in &raw_reqs {
                    let e = inf.check_expr(req_id, Some(&bool_ty));
                    let es = e.span;
                    inf.unify_at(es, &e.ty, &bool_ty, "`requires` expects");
                    checked_reqs.push(typed::ContractClause {
                        name: None,
                        expr: e,
                        span: es,
                    });
                }
                let mut c_expr = inf.check_expr(*concrete, concrete_ty.as_ref());
                if let Some(cty) = concrete_ty {
                    let cs = c_expr.span;
                    inf.unify_at(cs, &c_expr.ty, &cty, "refinement `internal` step expects");
                }
                let mut checked_dec = decreases.map(|m_id| {
                    let e = inf.check_expr(m_id, None);
                    let es = e.span;
                    typed::ContractClause {
                        name: None,
                        expr: e,
                        span: es,
                    }
                });
                let mut exprs: Vec<&mut typed::Expr> =
                    checked_reqs.iter_mut().map(|r| &mut r.expr).collect();
                exprs.push(&mut c_expr);
                if let Some(d) = &mut checked_dec {
                    exprs.push(&mut d.expr);
                }
                inf.finalize_contract_exprs(&mut exprs);
                let locals = std::mem::take(&mut inf.locals);
                drop(inf);
                obligations.push(typed::RefinementObligation {
                    name: cname,
                    span: clause.span,
                    locals,
                    params: param_locals,
                    project_local,
                    requires: checked_reqs,
                    kind: typed::RefinementObligationKind::Internal {
                        state_param,
                        concrete: c_expr,
                        decreases: checked_dec,
                    },
                });
            }
        }
    }

    c.refinements.push(typed::Refinement {
        name: ref_name,
        module,
        span: decl.span,
        project,
        obligations,
    });
}

// ---------------------------------------------------------------------------

/// An integer literal, waiting on its variable for the type it is checked
/// against.
#[derive(Clone)]
pub(crate) struct LitCheck<'b> {
    pub(crate) value: u128,
    pub(crate) negative: bool,
    pub(crate) raw: &'b str,
    pub(crate) span: Span,
}

/// The state of the or-pattern alternative being checked.
#[derive(Default)]
pub(crate) struct OrScope {
    /// Bindings made by the alternative being checked right now. It starts out
    /// holding the first alternative's, so a name bound by both is one local.
    pub(crate) current: HashMap<String, LocalId>,
    /// The names the alternative being checked right now binds itself, with
    /// their locals. `current` starts each alternative holding the first
    /// one's, so it can't say which names this one left out.
    pub(crate) named: Vec<(String, LocalId)>,
}

pub struct Infer<'a, 'b> {
    pub c: &'a mut Checker<'b>,
    /// The flat parse tree the body being checked lives in.
    ///
    /// It is `module`'s, and that is the module the body was written in: every
    /// `FnInfo`, `ConstInfo` and `ContextDeclInfo` is registered with the same
    /// `module` its `AstRef` names, so an id taken out of a declaration indexes
    /// this tree and no other. A body never reaches into another module's.
    ///
    /// Borrowed for `'b` — the modules live in `Checker::loaded`, which the
    /// checker only reads — so every id resolved through it is independent of
    /// the `&mut Checker` this holds, and a `match` arm may bind a name, a
    /// child list or a type expression out of the tree while the arm's body
    /// calls a `&mut self` method. That is the same reason `Checker::module`
    /// returns `&'a` rather than a `&self` borrow.
    pub(crate) t: &'b flat::Tree,
    pub(crate) module: ModuleId,
    pub(crate) generics: std::sync::Arc<[GenericInfo]>,
    pub(crate) ret: Ty,
    /// The method call being resolved, its receiver and arguments: what a fix
    /// that rewrites the call quotes. Read as text only for that fix.
    pub(crate) call: (flat::ExprId, &'b [flat::ExprId]),
    pub(crate) subst: Subst<LitCheck<'b>>,
    /// Every local in scope, innermost last: its name's hash and its id. A
    /// local's name is the one it was bound under, so a lookup compares the
    /// hash and then the name in [`Infer::locals`].
    ///
    /// One flat list rather than a map per scope: a body binds a handful of
    /// names, and walking them back from the innermost is quicker than hashing.
    /// Past [`UNINDEXED`] of them, the older ones are indexed by `shadows` and
    /// `latest`, so a body of a thousand `let`s does not walk a thousand of
    /// them for every name that is not a local at all.
    pub(crate) scopes: Vec<(u64, LocalId)>,
    /// For each of the oldest `shadows.len()` entries of `scopes`, the entry
    /// before it whose name has the same hash, or [`NO_SHADOW`].
    shadows: Vec<u32>,
    /// The innermost indexed entry of `scopes` for each name hash.
    latest: crate::hash::Map<u64, u32>,
    /// Emptied type lists, for a call being checked to borrow and give back.
    /// A call's arguments are calls too, so this holds one per level of
    /// nesting.
    pub(crate) ty_lists: Vec<Vec<Ty>>,
    pub(crate) locals: typed::Locals,
    pub(crate) params: Vec<LocalId>,
    pub(crate) self_con: Option<TyConId>,
    /// Locals holding an effect-carrying value, which a lambda may not
    /// capture (SPEC 10.6).
    pub(crate) effect_locals: std::collections::HashSet<LocalId>,
    /// Locals whose type mentions a type parameter in a position that would
    /// hold an effect if the parameter were instantiated at a context type. A
    /// lambda may not capture one of these either: the body is checked once,
    /// polymorphically (guides/compile-speed.md), so this is the last point at
    /// which the question can be asked at all. See `Tables::may_carry_effect`.
    pub(crate) poly_locals: std::collections::HashSet<LocalId>,
    pub(crate) lambda_depth: u32,
    pub(crate) obligations: Vec<(Ty, TraitId, Span)>,
    /// The bounds of `generics` this body has relied on, as
    /// [`typed::Body::bounds_used`] reports them. A cell because
    /// [`Infer::satisfies`] answers through `&self`.
    pub(crate) bounds_used: std::cell::RefCell<Vec<(u32, TraitId)>>,
    /// Template holes, checked after defaulting so `"${1 + 1}"` is fine.
    pub(crate) hole_checks: Vec<(Ty, Span)>,
    /// Calls to a bodyless declaration — an intrinsic the runtime supplies —
    /// with the type arguments the call site instantiated it at.
    pub(crate) erased_calls: Vec<(FnId, Vec<Ty>, Span)>,
    pub(crate) role: Role,
    /// Whether the body being checked supplies a method of an *effect*.
    ///
    /// That body is where the operation is implemented, so it is one of the
    /// two layers that may still call an effect method on a value — the other
    /// is the standard library, which [`Infer::role`] names. It is what keeps
    /// SPEC 10.8's attenuation wrapper writable: `ReadOnly<C>`'s `readFile`
    /// delegates with `self.0.readFile(path)`, and cannot delegate to
    /// `core/fs`'s wrapper, which is bounded `Allocator + FileSystemRead` where
    /// the `impl` carries only `C: FileSystemRead`. See `expressions.rs`'s `report_effect_method`.
    pub(crate) in_effect_impl: bool,
    /// Whether the body being checked is an entry's. A context may be built in
    /// an entry's body, not merely anywhere in the module that exports it.
    ///
    /// There may be more than one entry: a binary declaring a page and a worker
    /// enters through `main` and through `fetch`, and both build their own.
    pub(crate) in_main: bool,
    /// Whether the body being checked is a `test`'s. A test body is a run of
    /// statements rather than an expression, so it is the one block that may
    /// end without a result (`expressions.md` 6.3).
    pub(crate) in_test_body: bool,
    /// Whether the expression being checked sits inside a contract clause
    /// (`requires`, `ensures`, `invariant`, `recurses`, `terminates`).
    pub(crate) in_contract: bool,
    /// Whether the expression being checked sits inside an `ensures` clause.
    pub(crate) in_ensures: bool,
    /// Whether the expression being checked sits inside `old(...)`.
    pub(crate) in_old: bool,
    /// Whether the expression being checked sits inside a `ghost` field initializer.
    pub(crate) in_ghost: bool,
    /// Whether this function body triggers any static verification obligation.
    pub(crate) needs_verify: bool,
    /// The or-pattern being checked, if any.
    pub(crate) or_scope: Option<OrScope>,
    /// Names bound by the pattern currently being checked, so a duplicate
    /// within one pattern is caught.
    pub(crate) pattern_names: Vec<&'b str>,
    /// The regions covered by blocks in this body whose closing `}` was never
    /// written.
    ///
    /// Where such a block ends is the parser's guess, so everything it
    /// swallowed past the mistake is text the missing brace moved rather than
    /// a program somebody wrote. [`Infer::finish`] takes back what was
    /// reported from inside one, leaving the syntax error standing alone.
    pub(crate) broken: Vec<Span>,
    /// How many diagnostics had been reported before this body was looked at.
    /// The parser's own sit below it, so retracting counts from here.
    pub(crate) mark: usize,
    /// `Tables::ctx_types.len()` when checking of this body began, so
    /// [`Infer::finish`] resolves every inference variable inside context types
    /// minted during this body before `self.subst` is cleared.
    pub(crate) ctx_types_from: usize,
}

/// The buffers inference fills and empties within one body, kept on the
/// checker between bodies so each body reuses the allocations of the last.
#[derive(Default)]
pub(crate) struct Scratch<'b> {
    subst: Subst<LitCheck<'b>>,
    scopes: Vec<(u64, LocalId)>,
    shadows: Vec<u32>,
    latest: crate::hash::Map<u64, u32>,
    ty_lists: Vec<Vec<Ty>>,
    obligations: Vec<(Ty, TraitId, Span)>,
    pattern_names: Vec<&'b str>,
}

impl Drop for Infer<'_, '_> {
    fn drop(&mut self) {
        let mut subst = std::mem::take(&mut self.subst);
        subst.clear();
        let mut scopes = std::mem::take(&mut self.scopes);
        scopes.clear();
        let mut shadows = std::mem::take(&mut self.shadows);
        shadows.clear();
        let mut latest = std::mem::take(&mut self.latest);
        latest.clear();
        let ty_lists = std::mem::take(&mut self.ty_lists);
        let mut obligations = std::mem::take(&mut self.obligations);
        obligations.clear();
        let mut pattern_names = std::mem::take(&mut self.pattern_names);
        pattern_names.clear();
        self.c.scratch = Scratch {
            subst,
            scopes,
            shadows,
            latest,
            ty_lists,
            obligations,
            pattern_names,
        };
    }
}

/// An open scope: where its bindings start in [`Infer::scopes`].
pub(crate) struct Scope(usize);

/// No earlier binding shares the name's hash.
const NO_SHADOW: u32 = u32::MAX;

/// How many of the innermost bindings a lookup walks before it uses the index.
const UNINDEXED: usize = 32;

/// The hash a local's name is found by in [`Infer::scopes`].
fn name_hash(name: &str) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault};
    BuildHasherDefault::<crate::hash::FxHasher>::default().hash_one(name)
}

impl<'a, 'b> Infer<'a, 'b> {
    fn new(
        c: &'a mut Checker<'b>,
        module: ModuleId,
        generics: std::sync::Arc<[GenericInfo]>,
        ret: Ty,
    ) -> Self {
        let role = c.module(module).role;
        let mark = c.diags.items.len();
        let ctx_types_from = c.tables.ctx_types.len();
        let t = &c.module(module).ast.tree;
        let Scratch {
            subst,
            scopes,
            shadows,
            latest,
            ty_lists,
            obligations,
            pattern_names,
        } = std::mem::take(&mut c.scratch);
        Infer {
            c,
            t,
            module,
            generics,
            ret,
            call: (flat::ExprId(0), &[]),
            subst,
            scopes,
            shadows,
            latest,
            ty_lists,
            locals: typed::Locals::new(),
            params: Vec::new(),
            self_con: None,
            effect_locals: std::collections::HashSet::default(),
            poly_locals: std::collections::HashSet::default(),
            lambda_depth: 0,
            obligations,
            bounds_used: Default::default(),
            hole_checks: Vec::new(),
            erased_calls: Vec::new(),
            role,
            in_effect_impl: false,
            in_main: false,
            in_test_body: false,
            in_contract: false,
            in_ensures: false,
            in_old: false,
            in_ghost: false,
            needs_verify: false,
            or_scope: None,
            pattern_names,
            broken: Vec::new(),
            mark,
            ctx_types_from,
        }
    }

    /// The tree, detached from the `&self` borrow.
    ///
    /// `t` is a `&'b` reference and therefore `Copy`, so what comes back
    /// outlives this call and a checking method may hold a view, a child list
    /// or a name from it across its own `&mut self` recursion. Reading the
    /// field directly would reborrow `self`.
    pub(crate) fn tree(&self) -> &'b flat::Tree {
        self.t
    }

    /// Records what the capture rule needs to know about a newly bound local:
    /// whether it holds an effect, and — the part `is_effect_carrying` cannot
    /// see — whether it *would* hold one at some instantiation of the enclosing
    /// signature's generics (SPEC 10.6).
    ///
    /// Every binding form funnels through here, so the rule has no holes: a
    /// parameter, a `let`, a pattern binding, and a lambda's own parameters are
    /// all bindings an inner lambda could close over.
    pub(crate) fn note_capture_risk(&mut self, local: LocalId, ty: &Ty) {
        let risk = self.capture_risk(ty);
        self.mark_capture_risk(local, risk);
    }

    /// Whether a value of `ty` carries an effect, and whether it may at some
    /// instantiation: [`Infer::note_capture_risk`]'s question, asked once.
    pub(crate) fn capture_risk(&self, ty: &Ty) -> (bool, bool) {
        // `subst`, `generics` and `c` are different fields, so neither the
        // type nor the list is copied — and this runs for every parameter,
        // every `let` and every pattern binding.
        let resolved = &self.subst.shallow(ty);
        let carries = self.c.tables.is_effect_carrying(resolved, &self.generics);
        let may = !carries && self.c.tables.may_carry_effect(resolved, &self.generics);
        (carries, may)
    }

    pub(crate) fn mark_capture_risk(&mut self, local: LocalId, (carries, may): (bool, bool)) {
        if carries {
            self.effect_locals.insert(local);
        } else if may {
            self.poly_locals.insert(local);
        }
    }

    fn finish(mut self, expr: typed::Expr) -> typed::Body {
        crate::profile::work(crate::profile::Work::BodiesChecked, 1);
        // Only if nothing constrains a literal does the default apply.
        self.subst.default_numerics(&self.c.tables);
        let undetermined = self.discharge_obligations();
        self.check_literal_ranges();
        self.check_template_holes();
        self.check_erased_calls();
        // After the checks above, never before: they read an unbound variable
        // as "not yet known" and would report a type the body never wrote.
        self.subst.default_unconstrained();
        self.check_undetermined_bounds(undetermined, &[&expr]);
        self.retract_from_broken_blocks();
        let mut expr = expr;
        self.resolve_expr(&mut expr);
        self.resolve_ctx_types();
        let mut locals = std::mem::take(&mut self.locals);
        locals
            .iter_mut()
            .for_each(|l| self.subst.resolve_in_place(&mut l.ty));
        let mut bounds_used = self.bounds_used.take();
        bounds_used.sort_unstable();
        bounds_used.dedup();
        typed::Body {
            locals,
            params: std::mem::take(&mut self.params),
            expr,
            bounds_used,
            bounds_written: Vec::new(),
            needs_verify: self.needs_verify,
        }
    }

    #[cold]
    #[inline(never)]
    fn finalize_contract_exprs(&mut self, exprs: &mut [&mut typed::Expr]) {
        self.subst.default_numerics(&self.c.tables);
        let undetermined = self.discharge_obligations();
        self.check_literal_ranges();
        self.check_template_holes();
        self.check_erased_calls();
        self.subst.default_unconstrained();
        let refs: Vec<&typed::Expr> = exprs.iter().map(|e| &**e).collect();
        self.check_undetermined_bounds(undetermined, &refs);
        self.retract_from_broken_blocks();
        for e in exprs {
            self.resolve_expr(e);
        }
        self.resolve_ctx_types();
        let mut locals = std::mem::take(&mut self.locals);
        locals
            .iter_mut()
            .for_each(|l| self.subst.resolve_in_place(&mut l.ty));
        self.locals = locals;
    }

    /// Takes back everything this body reported from inside a block whose `}`
    /// was never written, so the reader is told the one mistake they made.
    ///
    /// The bindings stay on the body — that is what an editor reads. Runs
    /// after the deferred checks, because a literal's range and a template
    /// hole are reported long after the block they sit in returned.
    fn retract_from_broken_blocks(&mut self) {
        if self.broken.is_empty() {
            return;
        }
        let broken = std::mem::take(&mut self.broken);
        // Each pair compares the file first, so the two hold together only
        // in the block's own file.
        self.c.diags.retract_from(self.mark, |d| {
            broken.iter().any(|r| {
                (d.span.file, d.span.end) <= (r.file, r.end)
                    && (d.span.file, d.span.start) >= (r.file, r.start)
            })
        });
    }

    /// A callee is pre-monomorphization here, so only its type arguments need
    /// resolving.
    fn resolve_callee(&self, c: &mut typed::Callee) {
        self.resolve_all(&mut c.targs);
    }

    fn resolve_all(&self, tys: &mut [Ty]) {
        tys.iter_mut().for_each(|t| self.subst.resolve_in_place(t));
    }

    /// Resolves inference variables left inside `CtxType` bindings that were
    /// allocated during this body before their field types settled.
    #[inline]
    fn resolve_ctx_types(&mut self) {
        match self.ctx_types_from < self.c.tables.ctx_types.len() {
            false => {}
            true => {
                for cid in self.c.tables.ctx_types.ids().skip(self.ctx_types_from) {
                    let ctx = self.c.tables.ctx_types.get_mut(cid);
                    for (_, ty) in ctx.bindings.iter_mut() {
                        self.subst.resolve_in_place(ty);
                    }
                }
            }
        }
    }

    /// Applies the substitution to every type in a checked body, in place.
    ///
    /// In place because the tree is this body's own: rebuilding it moved every
    /// boxed child into a fresh box and copied every type, including the ones
    /// with no variable in them, which are most.
    fn resolve_expr(&self, e: &mut typed::Expr) {
        self.subst.resolve_in_place(&mut e.ty);
        match &mut e.kind {
            typed::ExprKind::CallValue { callee, args } => {
                self.resolve_expr(callee);
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::CallFn { func, args } => {
                self.resolve_callee(func);
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::CallTrait {
                recv, targs, args, ..
            } => {
                self.subst.resolve_in_place(recv);
                self.resolve_all(targs);
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::Intrinsic { targs, args, .. } => {
                self.resolve_all(targs);
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::StructLit {
                targs,
                fields: args,
                ..
            }
            | typed::ExprKind::EnumLit { targs, args, .. } => {
                self.resolve_all(targs);
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::StructUpdate { base, updates, .. } => {
                self.resolve_expr(base);
                updates.iter_mut().for_each(|(_, e)| self.resolve_expr(e));
            }
            typed::ExprKind::Tuple(args) => {
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::Array { elem, elems } => {
                self.subst.resolve_in_place(elem);
                elems.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::Prim { args, .. } => {
                args.iter_mut().for_each(|a| self.resolve_expr(a));
            }
            typed::ExprKind::Field { base, .. }
            | typed::ExprKind::Unary { arg: base, .. }
            | typed::ExprKind::TupleIndex { base, .. }
            | typed::ExprKind::Try { base, .. }
            | typed::ExprKind::CtxGet { base, .. } => self.resolve_expr(base),
            typed::ExprKind::Index { base, index, elem } => {
                self.resolve_expr(base);
                self.resolve_expr(index);
                self.subst.resolve_in_place(elem);
            }
            typed::ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    match s {
                        typed::Stmt::Let { pattern, value, .. } => {
                            self.resolve_pattern(pattern);
                            self.resolve_expr(value);
                        }
                        typed::Stmt::Expr(e) => self.resolve_expr(e),
                    }
                }
                if let Some(t) = tail {
                    self.resolve_expr(t);
                }
            }
            typed::ExprKind::If { cond, then, else_ } => {
                self.resolve_expr(cond);
                self.resolve_expr(then);
                self.resolve_expr(else_);
            }
            typed::ExprKind::Match { scrutinee, arms } => {
                self.resolve_expr(scrutinee);
                for a in arms {
                    self.resolve_pattern(&mut a.pattern);
                    if let Some(g) = &mut a.guard {
                        self.resolve_expr(g);
                    }
                    self.resolve_expr(&mut a.body);
                }
            }
            typed::ExprKind::Lambda { body, .. } => self.resolve_expr(body),
            typed::ExprKind::And { lhs, rhs } | typed::ExprKind::Or { lhs, rhs } => {
                self.resolve_expr(lhs);
                self.resolve_expr(rhs);
            }
            typed::ExprKind::Forall(q) => {
                q.cond.iter_mut().for_each(|c| self.resolve_expr(c));
                self.resolve_expr(&mut q.body);
            }
            typed::ExprKind::Old(inner) => self.resolve_expr(inner),
            typed::ExprKind::Template { parts } => {
                for p in parts {
                    if let typed::TemplatePart::Hole(h)
                    | typed::TemplatePart::Shown { value: h, .. } = p
                    {
                        self.resolve_expr(h);
                    }
                }
            }
            typed::ExprKind::CtxLit { bindings, .. } => {
                bindings.iter_mut().for_each(|(_, e)| self.resolve_expr(e))
            }
            typed::ExprKind::FnRef(c) => self.resolve_callee(c),
            _ => {}
        }
    }

    fn resolve_pattern(&self, p: &mut typed::Pattern) {
        self.subst.resolve_in_place(&mut p.ty);
        match &mut p.kind {
            typed::PatKind::Bind { sub: Some(s), .. } => self.resolve_pattern(s),
            typed::PatKind::Tuple(ps) | typed::PatKind::Or(ps) => {
                ps.iter_mut().for_each(|x| self.resolve_pattern(x));
            }
            typed::PatKind::Array { elem, elems, .. } => {
                self.subst.resolve_in_place(elem);
                elems.iter_mut().for_each(|x| self.resolve_pattern(x));
            }
            typed::PatKind::Struct { fields, .. } | typed::PatKind::Variant { fields, .. } => {
                fields
                    .iter_mut()
                    .for_each(|f| self.resolve_pattern(&mut f.pattern));
            }
            _ => {}
        }
    }

    // -- scopes -------------------------------------------------------------

    /// Opens a scope, which [`Infer::pop_scope`] closes.
    pub(crate) fn push_scope(&mut self) -> Scope {
        Scope(self.scopes.len())
    }

    /// Unbinds everything bound since `scope` was opened.
    pub(crate) fn pop_scope(&mut self, scope: Scope) {
        let Scope(start) = scope;
        let undone = self.shadows.split_off(start.min(self.shadows.len()));
        // Innermost first, so each name ends at the binding before the scope.
        for (prev, &(hash, _)) in undone.into_iter().zip(self.scopes.iter().skip(start)).rev() {
            if prev == NO_SHADOW {
                self.latest.remove(&hash);
            } else {
                self.latest.insert(hash, prev);
            }
        }
        self.scopes.truncate(start);
    }

    /// Binds `id` in the innermost scope under a name with this hash.
    fn push_binding(&mut self, hash: u64, id: LocalId) {
        self.scopes.push((hash, id));
        if self.scopes.len().saturating_sub(self.shadows.len()) > UNINDEXED {
            self.index_bindings();
        }
    }

    /// Indexes every binding not yet indexed.
    #[inline(never)]
    fn index_bindings(&mut self) {
        let from = self.shadows.len();
        for (at, &(h, _)) in self.scopes.iter().enumerate().skip(from) {
            let prev = self.latest.insert(h, at as u32).unwrap_or(NO_SHADOW);
            self.shadows.push(prev);
        }
    }

    pub(crate) fn new_local(&mut self, name: &str, ty: Ty, span: Span) -> LocalId {
        self.locals.push(typed::Local {
            name: Name::new(name),
            ty,
            span,
        })
    }

    /// A new local, bound in the innermost scope under the name it takes.
    pub(crate) fn bind_new(&mut self, name: Name, ty: Ty, span: Span) -> LocalId {
        let id = self.locals.push(typed::Local { name, ty, span });
        self.push_binding(name_hash(&name), id);
        id
    }

    pub(crate) fn bind(&mut self, name: &str, local: LocalId) {
        // Shadowing is permitted, both in nested scopes and within a block:
        // the innermost binding is the last one, and a lookup finds it first.
        debug_assert_eq!(
            self.local(local).name,
            name,
            "a local is bound under its own name"
        );
        self.push_binding(name_hash(name), local);
    }

    /// The local `name` is bound to here, if any. Always inlined: out of line,
    /// the call alone cost 1% of checking.
    #[inline(always)]
    pub(crate) fn lookup_local(&self, name: &str) -> Option<LocalId> {
        if crate::profile::counts_work() {
            return self.lookup_counted(name);
        }
        self.search_locals(name, &mut ())
    }

    /// [`Infer::lookup_local`] under the profile, which counts the bindings
    /// the search compared. Out of line, so a lookup without the profile
    /// carries only the flag's load.
    #[cold]
    #[inline(never)]
    fn lookup_counted(&self, name: &str) -> Option<LocalId> {
        let mut compared = 0;
        let found = self.search_locals(name, &mut compared);
        crate::profile::work(crate::profile::Work::LocalsCompared, compared);
        found
    }

    /// The search [`Infer::lookup_local`] makes, tallying each binding it
    /// compares into `compared`.
    #[inline(always)]
    fn search_locals<T: Tally>(&self, name: &str, compared: &mut T) -> Option<LocalId> {
        let hash = name_hash(name);
        let recent = self.scopes.get(self.shadows.len()..).unwrap_or(&[]);
        if let Some(&(_, id)) = recent.iter().rev().find(|(h, id)| {
            compared.tally();
            *h == hash && self.local(*id).name == name
        }) {
            return Some(id);
        }
        if self.shadows.is_empty() {
            return None;
        }
        self.lookup_indexed(hash, name, compared)
    }

    /// The same, among the bindings old enough to be indexed.
    #[inline(never)]
    fn lookup_indexed<T: Tally>(&self, hash: u64, name: &str, compared: &mut T) -> Option<LocalId> {
        let mut at = *self.latest.get(&hash)?;
        while let Some(&(_, id)) = self.scopes.get(at as usize) {
            compared.tally();
            if self.local(id).name == name {
                return Some(id);
            }
            at = *self.shadows.get(at as usize)?;
        }
        None
    }

    pub(crate) fn local(&self, id: LocalId) -> &typed::Local {
        self.locals.get(id)
    }

    pub(crate) fn local_ty(&self, id: LocalId) -> Ty {
        self.local(id).ty
    }

    // -- unification --------------------------------------------------------

    pub(crate) fn fresh(&mut self, span: Span) -> Ty {
        self.subst.fresh(span)
    }

    /// Unifies without reporting: the caller reports a failure itself,
    /// through [`Infer::unify_at`], which fails again the same way.
    pub(crate) fn unifies(&mut self, actual: &Ty, expected: &Ty) -> bool {
        self.subst.unify(&self.c.tables, actual, expected).is_ok()
    }

    /// Unifies, reporting a mismatch at `span`. Answers whether they unified.
    ///
    /// `what` is the label up to the expected type, verb included — "the
    /// annotation is", "each arm above is" — so it can agree with its subject.
    pub(crate) fn unify_at(&mut self, span: Span, actual: &Ty, expected: &Ty, what: &str) -> bool {
        let Err((a, b)) = self.subst.unify(&self.c.tables, actual, expected) else {
            return true;
        };
        {
            if let (TyKind::Ctx(found, _), TyKind::Ctx(wanted, _)) =
                (self.resolve(&a).kind(), self.resolve(&b).kind())
            {
                let (found, wanted) = (*found, *wanted);
                self.report_context_mismatch(span, found, wanted, what);
                return false;
            }
            // `bind`'s occurs check: the unknown type is one the other holds.
            let holds = |x: &Ty, y: &Ty| matches!(self.subst.shallow(x).kind(), TyKind::Var(v) if self.subst.occurs(*v, y));
            // Which side holds the variable decides which side's type contains it.
            let cyclic = (holds(&a, &b), holds(&b, &a));
            let (a_ty, b_ty) = (a, b);
            let a = show_in_diagnostic(&self.c.tables, &self.subst, &self.generics, &a);
            let b = show_in_diagnostic(&self.c.tables, &self.subst, &self.generics, &b);
            let (found, wanted) = self.told_apart((&a_ty, a.quoted()), (&b_ty, b.quoted()));
            let found_shown = found.clone();
            let mut d = Diagnostic::templated("type-mismatch", span)
                .with_bind("expected", wanted.clone())
                .with_bind("found", found.clone())
                .with_mismatch(wanted.clone(), found);
            d = d.with_label(format!("{what} {wanted}"));
            // There is no implicit promotion of any kind, and the most common
            // way to hit this is expecting one. The conversion is named
            // explicitly, because which one it is depends on whether the value
            // can fail to fit. Every other mismatch gets no `fix`: the only
            // sentence there is to write is "produce the expected type", which
            // the `expected` and `actual` lines have already said.
            // The page's sections each explain one kind of mismatch, so this
            // one prints only where the case is that kind.
            d = d.with_sections(&[]);
            if is_numeric_mismatch(&a, &b) {
                d = d
                    .with_sections(&["Numbers don't convert on their own"])
                    .with_note("there is no implicit promotion of any kind")
                    .with_fix(numeric_fix(&a, &b));
                // An integer literal fits every integer type, so a named type
                // it does not fit is a float type.
                if let (Some(written), Spelling::Code(_)) =
                    (self.decimal_literal_at(span, actual), &b)
                {
                    d = d.with_fix(format!("write `{written}.0`, a float literal"));
                }
            } else if let Some(note) = unpinned_literal_note(&a, &b) {
                d = d.with_note(note);
            } else if cyclic.0 || cyclic.1 {
                let holder = if cyclic.0 { &wanted } else { &found_shown };
                d = d.with_note(format!(
                    "the unknown type appears inside {holder}, and no type can contain itself"
                ));
            }
            self.c.diags.push(d);
        }
        false
    }

    /// The text of the one decimal integer literal that `actual` is the type
    /// of, where `span` is that literal: what a fix can rewrite in place.
    fn decimal_literal_at(&self, span: Span, actual: &Ty) -> Option<String> {
        let TyKind::Var(id) = self.resolve(actual).kind() else {
            return None;
        };
        let [lit] = self.subst.literals_of(*id) else {
            return None;
        };
        // `raw` is the literal as written, so never empty.
        let decimal = lit.raw.bytes().all(|b| b.is_ascii_digit() || b == b'_');
        (decimal && lit.span == span).then(|| {
            if lit.negative {
                format!("-{}", lit.raw)
            } else {
                lit.raw.to_string()
            }
        })
    }

    /// A numeric type's kind, and the primitive where it is pinned: `None`
    /// for an unpinned literal, which takes any type of its kind.
    pub(crate) fn numeric_kind(&self, t: &Ty) -> Option<(NumClass, Option<Prim>)> {
        let t = self.resolve(t);
        if let TyKind::Var(id) = t.kind() {
            return self.subst.class_of(*id).map(|c| (c, None));
        }
        let p = self.as_prim(&t)?;
        if p.is_integer() {
            Some((NumClass::Int, Some(p)))
        } else if p.is_float() {
            Some((NumClass::Float, Some(p)))
        } else {
            None
        }
    }

    /// The note and fix for `ty` lacking `trait_name` when `ty` has no
    /// declaration of its own to change: a function, a type parameter, an
    /// array or a tuple.
    pub(crate) fn unnamed_type_fix(
        &self,
        ty: &Ty,
        tr: TraitId,
        shown: &str,
    ) -> (Option<String>, String) {
        let trait_name = self.c.tables.trait_(tr).name.as_str();
        match ty.kind() {
            TyKind::Fn(..) => (
                Some("a function implements no trait, so two functions can't be compared, ordered, hashed or shown".to_string()),
                match trait_name {
                    "Equal" | "Ordered" => "call the functions and compare what they return".to_string(),
                    _ => format!("pass a value whose type implements `{trait_name}` instead of a function"),
                },
            ),
            TyKind::Param(_) => (
                None,
                format!("add `{trait_name}` to the bounds of `{shown}`, as in `<{shown}: {trait_name}>`"),
            ),
            TyKind::Array(_) | TyKind::Tuple(_) => {
                let lacking = if self.structural_trait(tr) {
                    self.lacking_component(*ty, tr, &mut Vec::new())
                } else {
                    *ty
                };
                if lacking == *ty {
                    return (
                        None,
                        format!("wrap the value in a struct that implements `{trait_name}`, or pass a type that does"),
                    );
                }
                let (note, fix) = self.element_shortfall(&lacking, tr, shown);
                (Some(note), fix)
            }
            _ => (None, format!("pass a value whose type implements `{trait_name}`")),
        }
    }

    /// Why an array or a tuple, shown as `shown`, falls short of a structural
    /// `tr`: a note naming `lacking`, the innermost type inside it that
    /// [`Infer::lacking_component`] found to fail, and the fix for that one.
    fn element_shortfall(&self, lacking: &Ty, tr: TraitId, shown: &str) -> (String, String) {
        let trait_name = &self.c.tables.trait_(tr).name;
        let c = self.show_ty(lacking);
        (
            format!("`{shown}` satisfies `{trait_name}` where its elements do, and `{c}` does not"),
            self.lacking_fix(lacking, tr, &c),
        )
    }

    /// Two different context types where one was expected.
    ///
    /// Every context type prints as "a context" elsewhere, so a type mismatch
    /// between two of them read "expected `a context`, found `a context`".
    /// This spells each one by its bindings and says what tells them apart.
    fn report_context_mismatch(
        &mut self,
        span: Span,
        found: CtxTypeId,
        wanted: CtxTypeId,
        what: &str,
    ) {
        let alike = self.show_context(found) == self.show_context(wanted);
        let (found_shown, wanted_shown) = self.told_apart(
            (&Ty::ctx(found), self.show_context(found)),
            (&Ty::ctx(wanted), self.show_context(wanted)),
        );
        let note = if alike {
            "the two contexts bind different types that have the same name, such as \
             two declared in different modules"
        } else {
            "two contexts are the same type only when they bind the same effects to the \
             same types"
        };
        let mut d = Diagnostic::templated("context-mismatch", span)
            .with_bind("expected", wanted_shown.clone())
            .with_bind("found", found_shown.clone())
            .with_mismatch(wanted_shown.clone(), found_shown)
            .with_note(note);
        d = d.with_label(format!("{what} {wanted_shown}"));
        self.c.diags.push(d);
    }

    /// A context type spelled by its bindings, quoted:
    /// `` `context { Clock: TestClock }` ``.
    fn show_context(&self, id: CtxTypeId) -> String {
        let parts: Vec<String> = self
            .c
            .tables
            .ctx_type(id)
            .bindings
            .iter()
            .map(|(t, ty)| {
                let effect = &self.c.tables.trait_(*t).name;
                format!(
                    "{effect}: {}",
                    show(&self.c.tables, Some(&self.subst), &self.generics, ty)
                )
            })
            .collect();
        if parts.is_empty() {
            "`context {}`".to_string()
        } else {
            format!("`context {{ {} }}`", parts.join(", "))
        }
    }

    /// A `.Variant` — as an expression or as a pattern — where the position
    /// expects something that is not an enum.
    ///
    /// It is an ordinary type mismatch, so it reads as one: the position wants
    /// `expected`, and what is written is a variant. The note teaches the
    /// syntax, because a reader who wrote the dot form usually believes the
    /// position is an enum, and nothing here can guess the value they meant.
    pub(crate) fn report_dot_form_against(&mut self, expected: &str, variant: &str, span: Span) {
        let wanted = format!("`{expected}`");
        let written = format!("a variant `.{variant}`");
        self.templated("type-mismatch", span)
            .bind("expected", wanted.clone())
            .bind("found", written.clone())
            .mismatch(wanted, written)
            .explain_sections(&["A `.Variant` is a variant"])
            .note(format!(
                "a value written with a leading dot names a variant of the enum the \
                 position expects, and this position expects `{expected}`"
            ));
    }

    /// A `.Variant` — as an expression or as a pattern — where nothing says
    /// which enum it belongs to. When exactly one enum in scope declares it,
    /// the fix names that enum. Nothing, when what should have said met a
    /// failure already reported.
    pub(crate) fn report_untyped_variant(&mut self, ty: Option<&Ty>, variant: &str, span: Span) {
        if ty.is_some_and(|t| self.subst.met_error(t)) {
            return;
        }
        let tables = &self.c.tables;
        let owners: Vec<(&str, TyConId, VariantId)> = self
            .c
            .scope(self.module)
            .visible()
            .filter_map(|(name, sym)| match sym {
                Sym::Ty(con) => tables.variant_index(*con, variant).map(|i| (name, *con, i)),
                _ => None,
            })
            .take(2)
            .collect();
        let fix = match owners[..] {
            [(name, con, i)] => {
                let carries = !tables.tycon(con).variant(i).fields.is_empty();
                let payload = if carries { "(...)" } else { "" };
                Some(format!("write `{name}.{variant}{payload}`, or annotate what this value is being used as"))
            }
            _ => None,
        };
        let d = self
            .templated("untyped-variant", span)
            .bind("variant", variant.to_string());
        // After the bind: every `bind` re-renders the page's own fix over it.
        if let Some(fix) = fix {
            d.fix(fix);
        }
    }

    /// A `.member` read from a value nothing has given a type yet, such as a
    /// closure's parameter with no annotation. Nothing, when the value met a
    /// failure already reported, such as a type from a failed import.
    pub(crate) fn report_untyped_receiver(&mut self, ty: &Ty, member: &str, span: Span) {
        if self.subst.met_error(ty) {
            return;
        }
        self.templated("untyped-receiver", span)
            .bind("member", member.to_string());
    }

    /// Whether nothing has said what `t` is yet: not even that it's a number.
    pub(crate) fn is_unsolved(&self, t: &Ty) -> bool {
        matches!(self.resolve(t).kind(), TyKind::Var(id) if self.subst.class_of(*id).is_none())
    }

    pub(crate) fn resolve(&self, t: &Ty) -> Ty {
        self.subst.shallow(t)
    }

    /// Whether `t` holds no inference variable anywhere, once resolved.
    ///
    /// `resolve` answers for the head only, which is all almost every caller
    /// needs. This is for the one that needs the whole type: an anonymous
    /// struct literal reads its type from above rather than solving for it, so
    /// `Holder<?>` is not a type it may be given even though its head is known.
    pub(crate) fn is_settled(&self, t: &Ty) -> bool {
        match self.resolve(t).kind() {
            TyKind::Var(_) => false,
            TyKind::Con(_, args) | TyKind::Tuple(args) => args.iter().all(|a| self.is_settled(a)),
            TyKind::Array(e) => self.is_settled(e),
            TyKind::Fn(params, ret) => {
                params.iter().all(|p| self.is_settled(p)) && self.is_settled(ret)
            }
            _ => true,
        }
    }

    pub(crate) fn prim(&self, p: Prim) -> Ty {
        self.c.tables.prim(p)
    }

    /// `as_prim` reads the head constructor and nothing else, and it runs
    /// twice per expression node through `coerce`, so it must not copy the
    /// type to ask.
    pub(crate) fn as_prim(&self, t: &Ty) -> Option<Prim> {
        self.c.tables.as_prim(&self.resolve(t))
    }

    /// Two quoted types, each same-named type followed by its module where
    /// the two would otherwise print alike. See [`told_apart`].
    pub(crate) fn told_apart(&self, a: (&Ty, String), b: (&Ty, String)) -> (String, String) {
        told_apart(&self.c.tables, Some(&self.subst), a, b, |m| {
            self.c.module(m).path.clone()
        })
    }

    pub(crate) fn show_ty(&self, t: &Ty) -> String {
        show(&self.c.tables, Some(&self.subst), &self.generics, t)
    }

    /// A diagnostic whose wording lives on its page. What follows is
    /// `.bind(…)` for each `{placeholder}` the page names.
    pub(crate) fn templated(&mut self, code: &str, span: Span) -> &mut Diagnostic {
        let items = &mut self.c.diags.items;
        let at = items.len();
        items.push(Diagnostic::templated(code, span));
        #[expect(
            clippy::indexing_slicing,
            reason = "the diagnostic was just pushed there"
        )]
        let d = &mut items[at];
        d
    }

    pub(crate) fn error_expr(&self, span: Span) -> typed::Expr {
        typed::Expr::new(typed::ExprKind::Error, Ty::ERROR, span)
    }

    // -- obligations --------------------------------------------------------

    /// Reports every obligation the body's types fail, and answers the ones
    /// that hold only because a type in them is still undetermined, for
    /// [`Infer::check_undetermined_bounds`] to ask again once it is `()`.
    fn discharge_obligations(&mut self) -> Vec<(Ty, TraitId, Span)> {
        let mut undetermined = Vec::new();
        let mut obligations = std::mem::take(&mut self.obligations);
        for (ty, tr, span) in obligations.drain(..) {
            let ty = self.subst.resolve(&ty);
            if self.satisfies(&ty, tr) {
                if mentions_var(&ty) {
                    undetermined.push((ty, tr, span));
                }
                continue;
            }
            let trait_name = self.c.tables.trait_(tr).name.clone();
            if let TyKind::Ctx(id, _) = ty.kind() {
                let shown = self.show_context(*id).trim_matches('`').to_string();
                self.templated("missing-impl", span)
                    .bind("type", shown)
                    .bind("trait", trait_name.clone())
                    .fix(format!(
                        "bind `{trait_name}` in the `context {{ ... }}` this call is handed"
                    ));
                continue;
            }
            let shown = self.show_ty(&ty);
            let mut note = None;
            let mut fix = None;
            // The one failure that is about the *kind* of type rather than a
            // missing implementation. Saying "add `derive Equal`" here would be
            // advice that cannot be taken.
            if !self.c.tables.trait_(tr).is_effect
                && self.c.tables.is_effect_carrying(&ty, &self.generics)
            {
                self.templated("effect-carrying-bound", span)
                    .bind("type", shown)
                    .bind("trait", trait_name);
                continue;
            }
            if let Some(con) = ty.head() {
                let derived = self
                    .c
                    .tables
                    .impls
                    .get(&(tr, con))
                    .is_some_and(|i| i.is_derived());
                if derived {
                    // The `derive` is there; one of the components it folds
                    // over is what fails, and naming it is the useful part.
                    let (n, f) = self.derived_shortfall(&ty, tr);
                    note = Some(n);
                    fix = Some(f);
                } else if let Some(imp) = self
                    .c
                    .tables
                    .impls
                    .get(&(tr, con))
                    .filter(|imp| !head_covers(&imp.head, &ty, imp.generics.len(), false))
                {
                    // The `impl` is for another instance of the constructor.
                    let head = show(&self.c.tables, None, &imp.generics, &imp.head);
                    note = Some(format!(
                        "the `impl {trait_name}` is for `{head}`, and `{shown}` isn't one"
                    ));
                    fix = Some(format!(
                        "pass a `{head}`, or widen the `impl` to cover `{shown}`"
                    ));
                } else if let Some((imp, (param, arg, missing))) =
                    self.c.tables.impls.get(&(tr, con)).and_then(|imp| {
                        Some((
                            imp,
                            self.unmet_impl_bound(imp, &ty, &mut DerivedWalk::new())?,
                        ))
                    })
                {
                    // The `impl` is there, and asks something of its type
                    // arguments that this one falls short of.
                    let head = show(&self.c.tables, None, &imp.generics, &imp.head);
                    let name = imp.generics.get(param).map_or("_", |g| g.name.as_str());
                    let lacking = self.c.tables.trait_(missing).name.clone();
                    let condition =
                        format!("`{head}` implements `{trait_name}` only when `{name}` satisfies `{lacking}`");
                    if let TyKind::Ctx(id, _) = arg.kind() {
                        // A context is the one argument whose fix is a
                        // binding rather than an `impl`.
                        let bound: Vec<String> = self
                            .c
                            .tables
                            .ctx_type(*id)
                            .bindings
                            .iter()
                            .map(|(t, _)| self.c.tables.trait_(*t).name.clone())
                            .collect();
                        let binds = if bound.is_empty() {
                            "no effects".to_string()
                        } else {
                            crate::diagnostics::names(&bound)
                        };
                        note = Some(format!(
                            "{condition}, and here `{name}` is a context that binds {binds}"
                        ));
                        fix = Some(format!(
                            "bind `{lacking}` in the `context {{ ... }}` this call is handed"
                        ));
                    } else {
                        let arg = self.show_ty(&arg);
                        note = Some(format!("{condition}, and here `{name}` is `{arg}`"));
                        fix = Some(format!("make `{arg}` satisfy `{lacking}`"));
                    }
                } else {
                    let has = self.c.traits_of(con);
                    if !has.is_empty() {
                        note = Some(format!(
                            "`{shown}` implements {}, but not `{trait_name}`",
                            crate::diagnostics::names(&has.into_iter().collect::<Vec<_>>())
                        ));
                    }
                    fix = Some(match self.c.toolchain_home(&ty, tr) {
                        Some(home) => crate::compiler::semantics::types::toolchain_conformance_fix(
                            &trait_name,
                            &shown,
                            &home,
                        ),
                        None => {
                            crate::compiler::semantics::types::conformance_fix(&trait_name, &shown)
                        }
                    });
                }
            }
            let fix = fix.unwrap_or_else(|| {
                let (n, fix) = self.unnamed_type_fix(&ty, tr, &shown);
                note = note.take().or(n);
                fix
            });
            let d = self.templated("missing-impl", span);
            d.bind("type", shown).bind("trait", trait_name);
            d.fix(fix);
            if let Some(n) = note {
                d.notes.push(n);
            }
        }
        // Kept for the next body. Discharging adds no obligation of its own.
        self.obligations = obligations;
        undetermined
    }

    /// A type nothing determines is `()`, and a bound on it holds only if `()`
    /// satisfies it. Asked here, at the call, because the generic body that
    /// relies on the bound is the wrong place to learn it fails.
    ///
    /// Not in a body that holds a mistake, reported or skipped by the parser: a
    /// broken argument determines nothing, and its own error is the one to fix.
    fn check_undetermined_bounds(
        &mut self,
        undetermined: Vec<(Ty, TraitId, Span)>,
        exprs: &[&typed::Expr],
    ) {
        if undetermined.is_empty() {
            return;
        }
        let reported = self.c.diags.items.get(self.mark..).unwrap_or_default();
        let mut broken = reported.iter().any(Diagnostic::is_error);
        for expr in exprs {
            typed::walk(expr, &mut |e| broken |= e.ty.is_error());
        }
        if broken {
            return;
        }
        for (ty, tr, span) in undetermined {
            let ty = self.subst.resolve(&ty);
            if self.satisfies(&ty, tr) {
                continue;
            }
            let shown = self.show_ty(&ty);
            let trait_name = self.c.tables.trait_(tr).name.clone();
            self.templated("undetermined-bounded-type", span)
                .bind("type", shown)
                .bind("trait", trait_name);
        }
    }

    /// Records that this body relied on `Ty::Param(param): tr`.
    pub(crate) fn note_bound_used(&self, param: u32, tr: TraitId) {
        self.bounds_used.borrow_mut().push((param, tr));
    }

    pub(crate) fn satisfies(&self, ty: &Ty, tr: TraitId) -> bool {
        let mut walk = DerivedWalk::new();
        let ok = self.satisfies_seen(ty, tr, &mut walk);
        walk.finish();
        ok
    }

    /// `seen` holds the type constructors whose components are already being
    /// checked further up this walk, and the types it found to pass.
    ///
    /// A derived implementation is a fold over the type's components, so
    /// deciding whether one satisfies a trait means asking the same question
    /// of its fields — and a recursive type asks it of itself. Reaching a
    /// constructor that is already on the stack means the answer depends on
    /// itself, and the honest answer to that is yes: the recursion is what
    /// makes it satisfiable, not what makes it fail.
    ///
    /// This was a `head() == Some(con)` test on the immediate component, which
    /// caught `Cons(L)` and missed `Cons([L])` — an array's head is not a
    /// constructor — so a type that recursed through *any* container hung the
    /// compiler until it ran out of stack.
    fn satisfies_seen(&self, ty: &Ty, tr: TraitId, seen: &mut SatisfiesWalk) -> bool {
        // A type is either part of the world or part of your data, and the
        // boundary is checked rather than assumed (SPEC 10.1). The nominal
        // half of that — no type implements both an effect and a trait — is
        // checked at the `impl`. This is the composite half: a type that
        // merely *mentions* an effect satisfies no ordinary bound either.
        //
        // It is what lets the capture rule exempt a bounded type parameter.
        // Without it, `struct Holder<C> { inner: C }` with a hand-written
        // `impl<C> Equal for Holder<C>` would let `Holder<Ctx>` through a
        // `T: Equal` bound, and a lambda in that function could capture the
        // capability inside it (SPEC 10.6).
        if !matches!(ty.kind(), TyKind::Error | TyKind::Var(_))
            && !self.c.tables.trait_(tr).is_effect
            && self.c.tables.is_effect_carrying(ty, &self.generics)
        {
            return false;
        }
        match ty.kind() {
            TyKind::Param(i) => {
                let held = self
                    .generics
                    .get(*i as usize)
                    .is_some_and(|g| g.bounds.contains(&tr));
                if held {
                    self.note_bound_used(*i, tr);
                }
                held
            }
            TyKind::Error | TyKind::Var(_) => true,
            TyKind::Ctx(id, _) => self.c.tables.ctx_type(*id).has(tr),
            TyKind::SelfTy => true,
            // `[T]`, tuples and function types satisfy the structural traits
            // when their components do (SPEC 5.11).
            TyKind::Array(e) => self.structural_trait(tr) && self.satisfies_seen(e, tr, seen),
            TyKind::Tuple(es) => {
                self.structural_trait(tr) && es.iter().all(|e| self.satisfies_seen(e, tr, seen))
            }
            TyKind::Unit => self.structural_trait(tr),
            TyKind::Con(id, args) => {
                if let Some(imp) = self.c.tables.impls.get(&(tr, *id)) {
                    // A derived impl requires every field type to satisfy the
                    // trait too.
                    let derived = imp.is_derived();
                    // `Flags` asks its fields to be `Bool`s, not to be
                    // `Flags`, and `check_flags` already said whether they are.
                    if derived
                        && matches!(self.c.tables.trait_(tr).name.as_str(), "Flags" | "Index")
                    {
                        return true;
                    }
                    if derived && self.c.underivable.contains(&(tr, *id)) {
                        return true;
                    }
                    if derived {
                        return seen.enter((*ty, tr), *ty, *id, |seen| {
                            self.derived_components_satisfy(*id, args, tr, seen)
                        });
                    }
                    return head_covers(&imp.head, ty, imp.generics.len(), false)
                        && self.unmet_impl_bound(imp, ty, seen).is_none();
                }
                false
            }
            TyKind::Fn(..) => false,
        }
    }

    /// The first of a hand-written `impl`'s own bounds that `ty` fails: the
    /// parameter's index, the type standing for it, and the trait it lacks.
    ///
    /// `impl<C: Stdout> Stdout for Scoped<C>` makes `Scoped<C>` a `Stdout`
    /// only where `C` is one. Matching the `impl`'s head against `ty` says
    /// which argument stands for `C`, and that argument is asked the same
    /// question in turn. Each one is a component of `ty`, so the walk only
    /// ever descends and needs no guard of its own; `seen` is passed along for
    /// the derived impls it reaches.
    ///
    /// A parameter the match leaves unbound, or binds to a type inference has
    /// not settled yet, is not counted against `ty`: the first was already
    /// reported at the `impl`, and the second has nothing yet to fail.
    fn unmet_impl_bound(
        &self,
        imp: &ImplInfo,
        ty: &Ty,
        seen: &mut SatisfiesWalk,
    ) -> Option<(usize, Ty, TraitId)> {
        if imp.generics.iter().all(|g| g.bounds.is_empty()) {
            return None;
        }
        let mut bound = vec![None; imp.generics.len()];
        bind_impl_params(&imp.head, ty, &mut bound);
        imp.generics
            .iter()
            .zip(bound)
            .enumerate()
            .find_map(|(i, (g, arg))| {
                let arg = arg?;
                let missing = g
                    .bounds
                    .iter()
                    .find(|b| !self.satisfies_seen(&arg, **b, seen))?;
                Some((i, arg, *missing))
            })
    }

    /// Why `ty`, whose `tr` is derived, falls short of it: a note naming the
    /// innermost component that lacks the trait, and the fix for that one.
    ///
    /// `ty` fails `tr`, so one of its components fails it on its own: a walk
    /// takes `ty` itself and a larger type of its constructor to pass, and
    /// [`Infer::lacking_component`] passes over the same ones.
    pub(crate) fn derived_shortfall(&self, ty: &Ty, tr: TraitId) -> (String, String) {
        let shown = self.show_ty(ty);
        let trait_name = &self.c.tables.trait_(tr).name;
        let lacking = self.lacking_component(*ty, tr, &mut Vec::new());
        let c = self.show_ty(&lacking);
        let note = format!(
            "`{shown}` derives `{trait_name}`, but `{c}` does not satisfy it, and a derived \
             implementation is a fold over the type's components"
        );
        (note, self.lacking_fix(&lacking, tr, &c))
    }

    /// The fix for `lacking`, shown as `c`, which [`Infer::lacking_component`]
    /// found to fail `tr` on its own.
    fn lacking_fix(&self, lacking: &Ty, tr: TraitId, c: &str) -> String {
        let trait_name = &self.c.tables.trait_(tr).name;
        if let Some(home) = self.c.toolchain_home(lacking, tr) {
            crate::compiler::semantics::types::toolchain_conformance_fix(trait_name, c, &home)
        } else if lacking.head().is_some() {
            format!("make `{c}` satisfy `{trait_name}` first")
        } else {
            self.unnamed_type_fix(lacking, tr, c).1
        }
    }

    /// The innermost type inside `ty` that fails `tr`, through derived types,
    /// arrays and tuples: `fn() => Int` in `Option<[Option<fn() => Int>]>`.
    /// `ty` itself when none of its components fails on its own.
    ///
    /// `path` holds the types it came through. A component among them, or one
    /// that grew from a type of its constructor there, is the recursion
    /// rather than the culprit (see `DerivedWalk`).
    fn lacking_component(&self, ty: Ty, tr: TraitId, path: &mut Vec<Ty>) -> Ty {
        let components = match ty.kind() {
            TyKind::Array(e) => vec![*e],
            TyKind::Tuple(es) => es.to_vec(),
            TyKind::Con(id, args)
                if self
                    .c
                    .tables
                    .impls
                    .get(&(tr, *id))
                    .is_some_and(|i| i.is_derived()) =>
            {
                self.derived_components(*id, args)
            }
            _ => return ty,
        };
        path.push(ty);
        let grew = |t: &Ty, path: &[Ty]| {
            path.iter().any(|p| {
                p.head().is_some()
                    && p.head() == t.head()
                    && derived_walk::size(*t) > derived_walk::size(*p)
            })
        };
        match components
            .into_iter()
            .find(|t| !path.contains(t) && !grew(t, path) && !self.satisfies(t, tr))
        {
            Some(t) => self.lacking_component(t, tr, path),
            None => ty,
        }
    }

    fn structural_trait(&self, tr: TraitId) -> bool {
        matches!(
            self.c.tables.trait_(tr).name.as_str(),
            "Equal" | "Ordered" | "Show" | "Hash" | "ToJson" | "FromJson"
        )
    }

    fn derived_components_satisfy(
        &self,
        con: TyConId,
        args: &[Ty],
        tr: TraitId,
        seen: &mut SatisfiesWalk,
    ) -> bool {
        // `con` is already on `seen`, so a component that reaches back to it —
        // directly, or through an array, a tuple, or another type that holds
        // one — stops there rather than asking the question again.
        self.derived_components(con, args)
            .iter()
            .all(|t| self.satisfies_seen(t, tr, seen))
    }

    /// What a derived implementation at `con<args>` folds over: its fields, or
    /// its variants' payloads. An `IndexSet` is encoded and decoded as the
    /// list of its members, so its one component is `K`, not its words.
    fn derived_components(&self, con: TyConId, args: &[Ty]) -> Vec<Ty> {
        if self.c.index_set.is_some_and(|k| k.con == con) {
            return args.to_vec();
        }
        let components: Vec<Ty> = match &self.c.tables.tycon(con).def {
            TyDef::Struct { fields, .. } => {
                fields.iter().filter(|f| !f.ghost).map(|f| f.ty).collect()
            }
            TyDef::Enum { variants } => variants
                .iter()
                .flat_map(|v| v.fields.iter().map(|f| f.ty))
                .collect(),
            TyDef::Prim(_) => Vec::new(),
        };
        components
            .iter()
            .map(|t| substitute(t, args, None))
            .collect()
    }

    // -- literal ranges -----------------------------------------------------

    /// Because a literal's type is known before it is checked, a literal that
    /// does not fit its type is a compile error, not a runtime surprise.
    fn check_literal_ranges(&mut self) {
        // `default_numerics` has run, so every integer literal has settled.
        let settled = self.subst.settled();
        settled.sort_by_key(|(lit, _)| lit.span.start);
        for (lit, p) in settled.drain(..) {
            let (lo, hi) = p.range();
            let fits = if lit.negative {
                p.is_signed() && (lit.value <= (lo.unsigned_abs()))
            } else {
                lit.value <= hi
            };
            if !fits {
                let name = p.prim().name();
                let raw = if lit.negative {
                    format!("-{}", lit.raw)
                } else {
                    lit.raw.to_string()
                };
                let mut d = Diagnostic::templated("literal-out-of-range", lit.span)
                    .with_bind("literal", raw.clone())
                    .with_bind("type", name);
                d = d
                    .with_mismatch(format!("a value `{name}` can hold"), raw.clone())
                    .with_fix(if lit.negative && !p.is_signed() {
                        format!("use a signed type, or drop the sign; `{name}` starts at 0")
                    } else {
                        format!("write a value inside `{name}`'s range, or annotate a wider type")
                    });
                if lit.negative && !p.is_signed() {
                    d = d.with_note(format!("`{name}` has no negative values"));
                } else {
                    d = d.with_note(format!("`{name}` holds {lo} to {hi}"));
                }
                self.c.diags.push(d);
            }
        }
    }
}

impl<'a, 'b> Infer<'a, 'b> {
    /// A literal zero divisor, or a literal shift count outside the width,
    /// aborts every time it runs, so it is a compile error instead.
    #[cold]
    #[inline(never)]
    pub(crate) fn report_zero_divisor(&mut self, span: Span) {
        self.c.diags.push(
            Diagnostic::templated("divide-by-zero", span)
                .with_label("this divisor is always zero")
                .with_fix("divide by a value that isn't zero, or check for zero first"),
        );
    }

    /// [`Infer::report_zero_divisor`] for a call of `f` whose second argument
    /// is the literal `m` at `at`, negated if `negative`, and the same for a
    /// shift's count.
    #[cold]
    #[inline(never)]
    pub(crate) fn check_literal_operand(&mut self, f: FnId, m: u128, negative: bool, at: Span) {
        let info = self.c.tables.fn_info(f);
        let path = self.c.module(info.module).path.as_str();
        match divisor_or_shift_width(path, &info.name) {
            Some(None) if m == 0 => self.report_zero_divisor(at),
            Some(Some(width)) if negative || m >= u128::from(width) => {
                let name = info.name.clone();
                let count = if negative {
                    format!("-{m}")
                } else {
                    m.to_string()
                };
                self.c.diags.push(
                    Diagnostic::templated("shift-out-of-range", at)
                        .with_bind("count", count)
                        .with_label(format!("`{name}` shifts within {width} bits"))
                        .with_fix(format!(
                            "shift by a count from 0 to {}",
                            width.saturating_sub(1)
                        )),
                );
            }
            _ => {}
        }
    }
}

/// A walk of [`Infer::satisfies`], which asks each type once for each trait.
type SatisfiesWalk = DerivedWalk<(Ty, TraitId)>;

/// `Some(None)` for a function whose second argument divides, `Some(Some(w))`
/// for a shift within `w` bits.
fn divisor_or_shift_width(module: &str, name: &str) -> Option<Option<u32>> {
    Some(match (module, name) {
        (
            "core/number",
            "divideFloor" | "divideCeiling" | "divideEuclidean" | "remainderEuclidean"
            | "quotientRemainder",
        )
        | ("core/time", "divide") => None,
        ("core/bits", "shiftLeftU8" | "shiftRightU8") => Some(8),
        ("core/bits", "shiftLeftU32" | "shiftRightU32") => Some(32),
        (
            "core/bits",
            "shiftLeft" | "shiftRight" | "shiftRightArithmetic" | "shiftLeftU64" | "shiftRightU64",
        ) => Some(64),
        _ => return None,
    })
}

impl<'a, 'b> Infer<'a, 'b> {
    /// A hole holds a primitive — `Int` (any width), `Float` (any width),
    /// `Bool`, `Char`, `Str` — or a value whose `Show` is **derived**
    /// (SPEC 3.6).
    ///
    /// The line is drawn at the derive rather than at the trait because of what
    /// interpolation may not do. A hole is rendered where the `Template` is
    /// built, and a `Template` names no context: `io.println(ctx, "hi ${name}")`
    /// needs `Stdout` and nothing else. A derived `Show` is a fold over the
    /// type's shape that the *runtime* performs — `middle::monomorphize` drops
    /// the context from `x.show(ctx)` at a derived impl already — so admitting
    /// those holes adds no bound to any signature. A hand-written
    /// `impl Show`'s `show<C: Allocator>(self, ctx: C)` has to be *called*, and
    /// there is no context here to call it with, so that conversion stays the
    /// author's: `${p.show(ctx)}`.
    /// Every call to a **bodyless declaration** was made at a type the body
    /// determines.
    ///
    /// An intrinsic's body is `cli/runtime`, compiled once against no Buri type
    /// at all, and the key the backend reaches it by carries no type arguments
    /// (`middle/monomorphize.rs`'s `GENERIC_INTRINSICS`). So the type argument
    /// at the call site is not merely the caller's opinion of what comes back —
    /// it is the *only* record of it, and everything the compiler generates
    /// around the value it answers is generated from it: its layout, and the
    /// release walk that lets go of whatever the block holds.
    ///
    /// A type argument nothing constrains is resolved to `()` a few lines below
    /// this, which is right for a value the body never inspects and built
    /// itself, and wrong for one the runtime hands back: `()` holds nothing, so
    /// the release frees the block and lets go of nothing inside it. That is a
    /// silent leak of every counted value the block was carrying, and
    /// `core/actor`'s `stop` is where it was found — a discard loop never looks
    /// inside what it drops, so nothing there determined the message type.
    ///
    /// **Before the defaulting**, because after it the two cases are one type.
    fn check_erased_calls(&mut self) {
        let calls = std::mem::take(&mut self.erased_calls);
        for (f, targs, span) in calls {
            // The declaration is read in place and the two strings are the only
            // thing taken out of it, so that reporting nothing costs nothing:
            // `answers_its_own_type` has already thrown away every call whose
            // parameters are all determined by an argument, which is most of
            // them.
            let (name, parameters) = {
                let info = self.c.tables.fn_info(f);
                let mut undetermined: Vec<&str> = Vec::new();
                for (i, (g, t)) in info.generics.iter().zip(&targs).enumerate() {
                    if answered_only(&info.params, &info.ret, i as u32)
                        && mentions_var(&self.subst.resolve(t))
                    {
                        undetermined.push(&g.name);
                    }
                }
                if undetermined.is_empty() {
                    continue;
                }
                (info.name.clone(), undetermined.join(", "))
            };
            self.c.diags.push(
                Diagnostic::templated("undetermined-type", span)
                    .with_bind("function", format!("`{name}`"))
                    .with_label("nothing here says what this answers")
                    .with_note(format!(
                        "nothing determines {parameters}, and a runtime operation is compiled \
                         once against no Buri type, so the type argument written at the call is \
                         the only record of what the value it answers holds"
                    ))
                    .with_fix(
                        "use the value the call answers at the type it really has, or write the \
                         type argument out",
                    ),
            );
        }
    }

    fn check_template_holes(&mut self) {
        let checks = std::mem::take(&mut self.hole_checks);
        for (ty, span) in checks {
            let resolved = self.subst.resolve(&ty);
            if matches!(resolved.kind(), TyKind::Error | TyKind::Var(_)) {
                continue;
            }
            // `()` renders as `()` under a derived `Show` and is admitted
            // *inside* a shape for that reason, but a hole holding one on its
            // own is a mistake with no rendering to ask for.
            if !matches!(resolved.kind(), TyKind::Unit) && self.renders_structurally_once(&resolved)
            {
                continue;
            }
            let shown = show(&self.c.tables, Some(&self.subst), &self.generics, &resolved);
            let mut d =
                Diagnostic::templated("not-interpolatable", span).with_bind("type", shown.clone());
            let show_tid = TraitId::SHOW;
            // Whether writing `derive Show` on *this* type would be the edit.
            // Not "does not satisfy `Show`", which a type whose components fall
            // short also fails — the derive belongs on the component then — and
            // never a primitive, since `Template` is the one that lands here
            // and there is no deriving `Show` for it.
            let undeclared = match resolved.head() {
                Some(con) => {
                    self.c.tables.as_prim(&resolved).is_none()
                        && !self.c.tables.impls.contains_key(&(show_tid, con))
                }
                _ => false,
            };
            // Three different mistakes, and the edit is different for each: a
            // rendering that exists and has to be *called*, a type parameter
            // whose instantiation decides which of the two it is, and a type
            // with no rendering at all. Where the hand-written `Show` is on a
            // component, the component is what the author has to look at.
            if let Some(hand) = self.hand_written_show_once(&resolved) {
                d = d.with_note(format!(
                    "`{hand}`'s `Show` is written by hand, and `show<C: Allocator>(self, ctx: C)` \
                     names a context a hole has no way to reach"
                ));
                if hand == shown {
                    d = d.with_fix("call it in the hole, as in `${x.show(ctx)}`");
                }
            } else if resolved.head().is_some_and(|con| {
                self.c
                    .tables
                    .impls
                    .get(&(show_tid, con))
                    .is_some_and(|i| i.is_derived())
            }) && !self.satisfies(&resolved, show_tid)
            {
                let (note, fix) = self.derived_shortfall(&resolved, show_tid);
                d = d.with_note(note).with_fix(fix);
            } else if matches!(resolved.kind(), TyKind::Array(_) | TyKind::Tuple(_))
                && !self.satisfies(&resolved, show_tid)
            {
                // Its elements fail `Show`, and an element fails it on its own,
                // since neither is the array or the tuple again.
                let lacking = self.lacking_component(resolved, show_tid, &mut Vec::new());
                let (note, fix) = self.element_shortfall(&lacking, show_tid, &shown);
                d = d.with_note(note).with_fix(fix);
            } else if matches!(resolved.kind(), TyKind::Param(_))
                && self.satisfies(&resolved, show_tid)
            {
                d = d
                    .with_note(format!(
                        "a `{shown}: Show` may be instantiated at a type whose `Show` is written \
                         by hand, so a hole cannot render it structurally"
                    ))
                    .with_fix("call it in the hole, as in `${x.show(ctx)}`");
            } else if self.c.tables.as_prim(&resolved) == Some(Prim::Template) {
                // A `Template` has no `show`; `str.format` is what makes a `Str`.
                d = d.with_fix(
                    "turn it into a `Str` first, as in `${str.format(ctx, x)}`, with \
                     `from \"core/str\" import * as str;`",
                );
            } else if matches!(resolved.kind(), TyKind::Param(_)) {
                d = d.with_fix(format!(
                    "give `{shown}` a `Show` bound, as in `{shown}: Show`, and call it in the hole, \
                     as in `${{x.show(ctx)}}`"
                ));
            } else if matches!(resolved.kind(), TyKind::Unit | TyKind::Ctx(..)) {
                d = d.with_fix("drop the hole: there's nothing in it to show");
            } else if let Some(home) = self.c.toolchain_home(&resolved, show_tid) {
                d = d.with_fix(
                    crate::compiler::semantics::types::toolchain_conformance_fix(
                        "Show", &shown, &home,
                    ),
                );
            } else if undeclared {
                d = d.with_fix(format!(
                    "add `derive Show for {shown};` in that type's own module, or render it \
                     first with `.show(ctx)`"
                ));
            }
            self.c.diags.push(d);
        }
    }

    /// [`Infer::renders_structurally`], in a walk of its own.
    fn renders_structurally_once(&self, ty: &Ty) -> bool {
        let mut walk = DerivedWalk::new();
        let ok = self.renders_structurally(ty, &mut walk);
        walk.finish();
        ok
    }

    /// [`Infer::hand_written_show`], in a walk of its own.
    fn hand_written_show_once(&self, ty: &Ty) -> Option<String> {
        let mut walk = DerivedWalk::new();
        let found = self.hand_written_show(ty, &mut walk);
        walk.finish();
        found
    }

    /// The first type in this shape whose `Show` is an `impl` rather than a
    /// `derive`, which is the one that keeps the whole hole out.
    fn hand_written_show(&self, ty: &Ty, seen: &mut DerivedWalk<Ty>) -> Option<String> {
        let tr = TraitId::SHOW;
        match ty.kind() {
            TyKind::Array(e) => self.hand_written_show(e, seen),
            TyKind::Tuple(es) => es.iter().find_map(|e| self.hand_written_show(e, seen)),
            TyKind::Con(id, args) => {
                if self.c.tables.as_prim(ty).is_some() {
                    return None;
                }
                let imp = self.c.tables.impls.get(&(tr, *id))?;
                if !imp.is_derived() {
                    return Some(show(&self.c.tables, Some(&self.subst), &self.generics, ty));
                }
                let mut found = None;
                seen.enter(*ty, *ty, *id, |seen| {
                    found = self
                        .component_types(*id, args)
                        .into_iter()
                        .find_map(|t| self.hand_written_show(&t, seen));
                    found.is_none()
                });
                found
            }
            _ => None,
        }
    }

    /// Whether a value of this type renders the way `derive Show` renders it,
    /// with no context: a primitive, an array or tuple of such, or a type
    /// whose `Show` impl is a `derive` — all the way down.
    ///
    /// The recursion is the same one [`Infer::satisfies`] performs for a
    /// derived impl, and for the same reason: a derived rendering is a fold
    /// over the components, so a component with a hand-written `Show` would be
    /// rendered structurally and disagree with its own `show`. `seen` stops a
    /// recursive type, whose answer depends on itself and is therefore yes.
    fn renders_structurally(&self, ty: &Ty, seen: &mut DerivedWalk<Ty>) -> bool {
        // A type that merely mentions an effect is part of the world rather
        // than part of your data, and nothing renders it (SPEC 10.1).
        if self.c.tables.is_effect_carrying(ty, &self.generics) {
            return false;
        }
        match ty.kind() {
            TyKind::Array(e) => self.renders_structurally(e, seen),
            TyKind::Tuple(es) => es.iter().all(|e| self.renders_structurally(e, seen)),
            TyKind::Con(id, args) => {
                if let Some(p) = self.c.tables.as_prim(ty) {
                    return p.is_integer()
                        || p.is_float()
                        || matches!(p, Prim::Bool | Prim::Char | Prim::Str);
                }
                let tr = TraitId::SHOW;
                let Some(imp) = self.c.tables.impls.get(&(tr, *id)) else {
                    return false;
                };
                if !imp.is_derived() {
                    return false;
                }
                seen.enter(*ty, *ty, *id, |seen| {
                    self.components_render_structurally(*id, args, seen)
                })
            }
            _ => false,
        }
    }

    fn components_render_structurally(
        &self,
        con: TyConId,
        args: &[Ty],
        seen: &mut DerivedWalk<Ty>,
    ) -> bool {
        self.component_types(con, args)
            .iter()
            .all(|t| matches!(t.kind(), TyKind::Unit) || self.renders_structurally(t, seen))
    }

    /// Every field and payload type of one type constructor, with the
    /// constructor's own arguments substituted in.
    fn component_types(&self, con: TyConId, args: &[Ty]) -> Vec<Ty> {
        let tycon = self.c.tables.tycon(con);
        let declared: Vec<Ty> = match &tycon.def {
            TyDef::Struct { fields, .. } => {
                fields.iter().filter(|f| !f.ghost).map(|f| f.ty).collect()
            }
            TyDef::Enum { variants } => variants
                .iter()
                .flat_map(|v| v.fields.iter().map(|f| f.ty))
                .collect(),
            TyDef::Prim(_) => Vec::new(),
        };
        declared.iter().map(|t| substitute(t, args, None)).collect()
    }
}

/// The conversion to reach for, named exactly. Which one it is depends on
/// whether the value can fail to fit, so a generic "convert it" would leave the
/// reader to work out the return type for themselves.
fn numeric_fix(actual: &Spelling, expected: &Spelling) -> String {
    match (actual, expected) {
        // Neither side is pinned, so there is no conversion to name: one of the
        // two literals has to be written in the other's kind.
        (Spelling::Literal(_), Spelling::Literal(_)) => {
            return "write both literals in the same kind, either both integers or both floats"
                .to_string();
        }
        // A literal has not been pinned to a type yet, so an annotation is the
        // edit, not a conversion.
        // A literal takes any type of its own kind, so the type it can't take
        // is of the other kind, and the literal is what to rewrite.
        (Spelling::Literal(NumClass::Int), _) => {
            return "write it as a float literal, with a decimal point".to_string();
        }
        (Spelling::Literal(NumClass::Float), _) => {
            return "write an integer literal here; a float literal never becomes an integer"
                .to_string();
        }
        (_, Spelling::Literal(_)) => {
            return format!(
                "write a literal of the right kind, or convert with `.to{}()`",
                sized_name(actual.name())
            );
        }
        _ => {}
    }
    let (actual_shown, expected_shown) = (actual.name(), expected.name());
    let (actual, expected) = (sized_name(actual_shown), sized_name(expected_shown));
    let exact = matches!(
        (actual, expected),
        ("I8", "I16" | "I32" | "I64" | "I128" | "F64")
            | ("I16", "I32" | "I64" | "I128" | "F64")
            | ("I32", "I64" | "I128" | "F64")
            | ("I64", "I128")
            | (
                "U8",
                "U16" | "U32" | "U64" | "U128" | "I16" | "I32" | "I64" | "I128" | "F64"
            )
            | (
                "U16",
                "U32" | "U64" | "U128" | "I32" | "I64" | "I128" | "F64"
            )
            | ("U32", "U64" | "U128" | "I64" | "I128" | "F64")
            | ("U64", "U128" | "I128")
            | ("F32", "F64")
    );
    if exact {
        format!("convert explicitly: `.to{expected}()`, which is exact for every `{actual_shown}`")
    } else {
        format!(
            "convert explicitly with `.to{expected}()?`, which returns a \
             `Result<{expected_shown}, RangeError>` because not every `{actual_shown}` fits"
        )
    }
}

fn is_numeric_mismatch(a: &Spelling, b: &Spelling) -> bool {
    let numericish = |s: &Spelling| match s {
        Spelling::Code(name) => {
            sized_name(name) != name
                || Prim::named(name).is_some_and(|p| p.is_integer() || p.is_float())
        }
        Spelling::Literal(_) => true,
        Spelling::Unconstrained => false,
    };
    numericish(a) && numericish(b) && a != b
}

/// The message names the literal by its default, so the note says the literal
/// is not held to it: any type of the class would have done, and this is not one.
fn unpinned_literal_note(a: &Spelling, b: &Spelling) -> Option<String> {
    let (class, other) = match (a, b) {
        (Spelling::Literal(class), Spelling::Code(other))
        | (Spelling::Code(other), Spelling::Literal(class)) => (class, other),
        _ => return None,
    };
    let kind = match class {
        NumClass::Int => "integer",
        NumClass::Float => "float",
    };
    Some(format!(
        "{} defaults to `{}` but takes any {kind} type, and `{other}` is not one",
        class.literal_phrase(),
        class.default_name()
    ))
}

/// Whether a **resolved** type still holds an unbound inference variable.
///
/// `Subst::resolve` has already followed every binding, so a `Ty::Var` left in
/// the tree is one nothing in the body ever constrained.
fn mentions_var(ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Var(_) => true,
        TyKind::Con(_, args) => args.iter().any(mentions_var),
        TyKind::Array(e) => mentions_var(e),
        TyKind::Tuple(es) => es.iter().any(mentions_var),
        TyKind::Fn(ps, r) => ps.iter().any(mentions_var) || mentions_var(r),
        _ => false,
    }
}

/// Whether a declaration's `i`th type parameter is one **only its answer**
/// mentions.
///
/// That is the shape where the runtime is the sole source of a value of the
/// type: nothing the caller passes in has it, so nothing the caller passes in
/// can say what it is. A parameter that also appears in an argument — a step's
/// error type, a context — is determined by the argument or is a type no value
/// is ever built at, and neither is this check's business.
fn answered_only(params: &[ParamInfo], ret: &Ty, i: u32) -> bool {
    !params.iter().any(|p| mentions_param(&p.ty, i)) && mentions_param(ret, i)
}

/// Whether a declaration has any such parameter at all.
///
/// The gate on the recording side, and it is what keeps this whole check off
/// the hot path: nearly every generic intrinsic — the whole of `core/list`, the
/// conversions, the renderers — takes each of its type parameters in an
/// argument, so nearly every call site answers `false` here and is never
/// recorded. `core/actor`'s entries are the family it is here for.
pub(crate) fn answers_its_own_type(info: &FnInfo) -> bool {
    (0..info.generics.len() as u32).any(|i| answered_only(&info.params, &info.ret, i))
}

/// Whether a type mentions the `i`th rigid generic parameter of its item.
fn mentions_param(ty: &Ty, i: u32) -> bool {
    match ty.kind() {
        TyKind::Param(p) => *p == i,
        TyKind::Con(_, args) => args.iter().any(|a| mentions_param(a, i)),
        TyKind::Array(e) => mentions_param(e, i),
        TyKind::Tuple(es) => es.iter().any(|e| mentions_param(e, i)),
        TyKind::Fn(ps, r) => ps.iter().any(|p| mentions_param(p, i)) || mentions_param(r, i),
        _ => false,
    }
}

/// Whether an `impl`'s head names `ty`: `Box<Int>` covers `Box<Int>` and not
/// `Box<Str>`, and `Twin<T, T>` covers `Twin<Int, Int>` and not `Twin<Int, Str>`.
///
/// A part of `ty` inference hasn't settled, or that is already an error,
/// matches anything. So does a type parameter of `ty`'s own when `open`: a
/// `derive` is checked before its type arguments are known.
pub(crate) fn head_covers(head: &Ty, ty: &Ty, generics: usize, open: bool) -> bool {
    fn go(head: &Ty, ty: &Ty, bound: &mut [Option<Ty>], open: bool) -> bool {
        if head == ty {
            return true;
        }
        match (head.kind(), ty.kind()) {
            (_, TyKind::Var(_) | TyKind::Error | TyKind::SelfTy) => true,
            (_, TyKind::Param(_)) if open => true,
            (TyKind::Param(i), _) => match bound.get_mut(*i as usize) {
                Some(Some(first)) => {
                    let first = *first;
                    go(&first, ty, &mut [], open)
                }
                Some(slot) => {
                    *slot = Some(*ty);
                    true
                }
                None => false,
            },
            (TyKind::Con(x, xs), TyKind::Con(y, ys)) => {
                x == y && xs.iter().zip(ys.iter()).all(|(h, t)| go(h, t, bound, open))
            }
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(h, t)| go(h, t, bound, open))
            }
            (TyKind::Array(h), TyKind::Array(t)) => go(h, t, bound, open),
            (TyKind::Fn(xs, a), TyKind::Fn(ys, b)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys.iter()).all(|(h, t)| go(h, t, bound, open))
                    && go(a, b, bound, open)
            }
            _ => false,
        }
    }
    go(head, ty, &mut vec![None; generics], open)
}

/// Binds an `impl`'s type parameters by matching its head against a type the
/// head names: `Scoped<C>` against `Scoped<Ctx>` binds `C` to `Ctx`.
///
/// A part of `ty` that inference has not settled, or that is already an
/// error, matches anything and binds nothing, so a parameter it would have
/// decided stays `None` and is not held against the type. A parameter the
/// head mentions twice keeps its first binding.
fn bind_impl_params(head: &Ty, ty: &Ty, bound: &mut [Option<Ty>]) {
    match (head.kind(), ty.kind()) {
        (_, TyKind::Var(_) | TyKind::Error) => {}
        (TyKind::Param(i), _) => {
            if let Some(slot @ None) = bound.get_mut(*i as usize) {
                *slot = Some(*ty);
            }
        }
        (TyKind::Con(_, xs), TyKind::Con(_, ys)) | (TyKind::Tuple(xs), TyKind::Tuple(ys)) => {
            xs.iter()
                .zip(ys.iter())
                .for_each(|(h, t)| bind_impl_params(h, t, bound));
        }
        (TyKind::Array(h), TyKind::Array(t)) => bind_impl_params(h, t, bound),
        (TyKind::Fn(xs, a), TyKind::Fn(ys, b)) => {
            xs.iter()
                .zip(ys.iter())
                .for_each(|(h, t)| bind_impl_params(h, t, bound));
            bind_impl_params(a, b, bound);
        }
        _ => {}
    }
}
