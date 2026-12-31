//! Dependency-aware modular verification cache.
//!
//! Each verified function is keyed by its lowered IR, its own contracts,
//! the transitive closure of all referenced struct/enum invariants and
//! transitions (from signatures, locals, body expressions, contracts, and
//! direct callees), and ONLY the signatures and contracts of callees it uses
//! modularly. Any definition whose body was unfolded during verification is
//! recorded alongside the entry so a body edit invalidates dependent proofs,
//! while a contract-preserving body edit on a non-unfolded callee preserves
//! caller proofs.
//!
//! Proved [`ObligationRecord`]s are persisted verbatim in the cache entry so
//! cache hits reproduce the exact obligation identities, kinds, spans, and
//! executability classifications of a fresh run.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use buri_diagnostics::diagnostics::{FileId, Span};
use buri_hash::build::sha256::Sha256;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{
    self, Expr, ExprKind, FnContracts, Pattern, Stmt, TemplatePart,
};
use buri_semantics::compiler::semantics::types::{
    ConstId, CtxTypeId, FnId, TraitId, Ty, TyConId, TyDef, TyKind,
};

use crate::cycles::LemmaCycles;
use crate::report::{Executability, ObligationRecord, ObligationStatus};

/// On-disk per-function verification cache rooted under `<cache_dir>/verify`.
#[derive(Clone, Debug)]
pub struct VerifyCache {
    dir: PathBuf,
    toolchain_id: String,
}

impl VerifyCache {
    pub fn new(dir: PathBuf, toolchain_id: String) -> Self {
        Self { dir, toolchain_id }
    }

    pub fn lookup(
        &self,
        checked: &Checked,
        fid: FnId,
        body: &typed::Body,
        cycles: &LemmaCycles,
    ) -> Option<Vec<ObligationRecord>> {
        let key = self.fn_key(checked, fid, body, cycles);
        let path = self.entry_path(&key);
        let text = std::fs::read_to_string(path).ok()?;
        let mut lines = text.lines();
        if lines.next() != Some("ok-v9") {
            return None;
        }
        let mut deps = Vec::new();
        let mut obligations = Vec::new();
        for line in lines {
            if let Some(rest) = line.strip_prefix("unfolded:") {
                let (qual_key, hash) = rest.split_once('=')?;
                deps.push((qual_key.to_string(), hash.to_string()));
            } else if let Some(rest) = line.strip_prefix("obligation:") {
                obligations.push(parse_obligation(rest)?);
            } else if !line.is_empty() {
                return None;
            }
        }
        if obligations.is_empty() {
            return None;
        }
        // Validate every recorded unfolded definition body still matches using
        // its module-qualified function key.
        for (qual_key, expected_hash) in deps {
            let current = find_fn_hash_by_qual_key(checked, &qual_key, cycles)?;
            if current != expected_hash {
                return None;
            }
        }
        Some(obligations)
    }

    pub fn store(
        &self,
        checked: &Checked,
        fid: FnId,
        body: &typed::Body,
        cycles: &LemmaCycles,
        unfolded_fns: &HashSet<FnId>,
        obligations: &[ObligationRecord],
    ) {
        let key = self.fn_key(checked, fid, body, cycles);
        let _ = std::fs::create_dir_all(&self.dir);
        let mut deps: BTreeMap<String, String> = BTreeMap::new();
        for &ufid in unfolded_fns {
            deps.extend(checked.bodies.get(&ufid).map(|ubody| {
                (
                    fn_qual_key(checked, ufid),
                    hash_unfolded_fn(checked, ufid, ubody, cycles),
                )
            }));
        }
        let mut content = String::from("ok-v9\n");
        for (qual_key, h) in deps {
            content.push_str("unfolded:");
            content.push_str(&qual_key);
            content.push('=');
            content.push_str(&h);
            content.push('\n');
        }
        for ob in obligations {
            content.push_str("obligation:");
            format_obligation(ob, &mut content);
            content.push('\n');
        }
        let _ = std::fs::write(self.entry_path(&key), content);
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.vcache"))
    }

    fn fn_key(
        &self,
        checked: &Checked,
        fid: FnId,
        body: &typed::Body,
        cycles: &LemmaCycles,
    ) -> String {
        let mut h = Sha256::new();
        h.update(b"buri-verify-cache-v9\0");
        h.update(self.toolchain_id.as_bytes());
        h.update(b"\0");
        hash_stdlib_modules(checked, &mut h);

        let info = checked.tables.fn_info(fid);
        h.update(fn_qual_key(checked, fid).as_bytes());
        h.update(b"\0");
        h.update(format!("{:?}", info.span).as_bytes());
        h.update(b"\0");
        h.update(&[
            u8::from(info.is_lemma),
            u8::from(cycles.is_unmeasured_cycle(fid)),
            u8::from(cycles.may_not_terminate(fid)),
        ]);
        h.update(b"\0");
        hash_fn_sig(checked, fid, &mut h);
        h.update(hash_body(body).as_bytes());
        h.update(b"\0");
        hash_fn_generics(checked, fid, &mut h);
        h.update(b"\0");

        if let Some(fc) = checked.fn_contracts.get(&fid) {
            h.update(format!("{fc:?}").as_bytes());
        }
        h.update(b"\0");

        // Compute the transitive closure of:
        // - callees (from body, contracts, struct invariants/transitions, forall, fn refs, const initializers)
        // - indirect/trait callees from `cycles.direct_callees`
        // - all members of `fid`'s cyclic SCC (including their bodies)
        // - referenced module constants and their initializers
        // - reachable nominal types and their invariants/transitions
        let mut deps = collect_transitive_deps(checked, fid, body, cycles);
        for &cid in cycles.direct_callees(fid) {
            if !deps.fns.contains(&cid) {
                deps.fns.push(cid);
            }
        }

        for cid in deps.fns {
            h.update(b"callee:");
            h.update(fn_qual_key(checked, cid).as_bytes());
            h.update(b":");
            h.update(&[
                u8::from(cycles.is_unmeasured_cycle(cid)),
                u8::from(cycles.may_not_terminate(cid)),
                u8::from(checked.bodies.contains_key(&cid)),
                u8::from(checked.tables.fn_info(cid).is_lemma),
            ]);
            hash_fn_sig(checked, cid, &mut h);
            hash_fn_generics(checked, cid, &mut h);
            if let Some(cfc) = checked.fn_contracts.get(&cid) {
                h.update(format!("{cfc:?}").as_bytes());
            }
            if cycles.same_cycle(fid, cid) {
                for cbody in checked.bodies.get(&cid).iter() {
                    h.update(b"scc:");
                    h.update(hash_body(cbody).as_bytes());
                }
            }
        }

        for const_id in deps.consts {
            let cinfo = checked.tables.const_(const_id);
            h.update(b"const:");
            h.update(format!("m{}:{}:{:?}", cinfo.module.index(), cinfo.name, cinfo.ty).as_bytes());
            for init in checked.consts.get(&const_id).iter() {
                h.update(b"=");
                h.update(format!("{init:?}").as_bytes());
            }
        }

        for con in deps.tycons {
            hash_tycon_summary(checked, con, b"tycon:", &mut h);
        }

        for tid in deps.traits {
            let tr = checked.tables.trait_(tid);
            h.update(b"trait:");
            h.update(
                format!(
                    "t{}:{}:{}",
                    tr.module.index(),
                    tr.name,
                    u8::from(tr.is_effect)
                )
                .as_bytes(),
            );
        }

        h.finish()
    }
}

fn hash_tycon_summary(checked: &Checked, con: TyConId, tag: &[u8], h: &mut Sha256) {
    let tycon = checked.tables.tycon(con);
    h.update(tag);
    let eq_impl = checked
        .tables
        .impls
        .get(&(TraitId::EQUAL, con))
        .map(|i| i.is_derived());
    h.update(
        format!(
            "m{}:{}:{}:{:?}",
            tycon.module.index(),
            tycon.name,
            u8::from(checked.tables.con_carries_effect(con)),
            eq_impl,
        )
        .as_bytes(),
    );
    match &tycon.def {
        TyDef::Prim(p) => {
            h.update(format!(":prim:{p:?}").as_bytes());
        }
        TyDef::Struct { fields, .. } => {
            h.update(b":struct:");
            for f in fields.iter() {
                h.update(format!("{}:{:?}:{};", f.name, f.ty, u8::from(f.ghost)).as_bytes());
            }
        }
        TyDef::Enum { variants } => {
            h.update(b":enum:");
            for v in variants.iter() {
                h.update(format!("{}(", v.name).as_bytes());
                for f in v.fields.iter() {
                    h.update(format!("{}:{:?},", f.name, f.ty).as_bytes());
                }
                h.update(b");");
            }
        }
    }
    if let Some(invs) = checked.struct_invariants.get(&con) {
        h.update(b":");
        h.update(format!("{invs:?}").as_bytes());
    }
}

struct TransitiveDeps {
    fns: Vec<FnId>,
    consts: Vec<ConstId>,
    tycons: Vec<TyConId>,
    traits: Vec<TraitId>,
}

#[derive(Default)]
struct DepWorklist {
    visited_fns: HashSet<FnId>,
    fn_queue: Vec<FnId>,
    visited_consts: HashSet<ConstId>,
    const_queue: Vec<ConstId>,
    visited_tycons: HashSet<TyConId>,
    tycon_queue: Vec<TyConId>,
    visited_ctx_types: HashSet<CtxTypeId>,
    ctx_type_queue: Vec<CtxTypeId>,
    visited_traits: HashSet<TraitId>,
}

impl DepWorklist {
    fn push_fn(&mut self, fid: FnId) {
        if self.visited_fns.insert(fid) {
            self.fn_queue.push(fid);
        }
    }

    fn push_const(&mut self, cid: ConstId) {
        if self.visited_consts.insert(cid) {
            self.const_queue.push(cid);
        }
    }

    fn push_tycon(&mut self, con: TyConId) {
        if self.visited_tycons.insert(con) {
            self.tycon_queue.push(con);
        }
    }

    fn push_ctx_type(&mut self, cid: CtxTypeId) {
        if self.visited_ctx_types.insert(cid) {
            self.ctx_type_queue.push(cid);
        }
    }

    fn push_trait(&mut self, tid: TraitId) {
        self.visited_traits.insert(tid);
    }
}

/// Compute the deterministic transitive closure of all callees, cyclic SCC
/// members, module constants, and nominal `TyConId`s reachable from `fid`.
fn collect_transitive_deps(
    checked: &Checked,
    fid: FnId,
    body: &typed::Body,
    cycles: &LemmaCycles,
) -> TransitiveDeps {
    let mut wl = DepWorklist::default();

    let info = checked.tables.fn_info(fid);
    collect_ty_deps(info.ret, &mut wl);
    for p in &info.params {
        collect_ty_deps(p.ty, &mut wl);
    }
    for local in body.locals.iter() {
        collect_ty_deps(local.ty, &mut wl);
    }
    collect_expr_deps(&body.expr, &mut wl);
    if let Some(fc) = checked.fn_contracts.get(&fid) {
        collect_contracts_deps(fc, &mut wl);
    }
    for scc_fid in cycles.scc_members(fid) {
        wl.push_fn(scc_fid);
    }

    expand_worklist(checked, Some((fid, cycles)), &mut wl);

    let fns = sort_fns(checked, wl.visited_fns);
    let consts = sort_consts(checked, wl.visited_consts);
    let tycons = sort_tycons(checked, wl.visited_tycons);
    let traits = sort_traits(checked, wl.visited_traits);

    TransitiveDeps {
        fns,
        consts,
        tycons,
        traits,
    }
}

fn expand_worklist(checked: &Checked, scc_ctx: Option<(FnId, &LemmaCycles)>, wl: &mut DepWorklist) {
    loop {
        if let Some(cid) = wl.fn_queue.pop() {
            let cinfo = checked.tables.fn_info(cid);
            collect_ty_deps(cinfo.ret, wl);
            for p in &cinfo.params {
                collect_ty_deps(p.ty, wl);
            }
            if let Some(cfc) = checked.fn_contracts.get(&cid) {
                collect_contracts_deps(cfc, wl);
            }
            if let Some((root_fid, cycles)) = scc_ctx {
                if cycles.same_cycle(root_fid, cid) {
                    for cbody in checked.bodies.get(&cid).iter() {
                        collect_expr_deps(&cbody.expr, wl);
                    }
                }
            }
            continue;
        }
        if let Some(const_id) = wl.const_queue.pop() {
            let cinfo = checked.tables.const_(const_id);
            collect_ty_deps(cinfo.ty, wl);
            for init in checked.consts.get(&const_id).iter() {
                collect_expr_deps(init, wl);
            }
            continue;
        }
        if let Some(con) = wl.tycon_queue.pop() {
            match &checked.tables.tycon(con).def {
                TyDef::Struct { fields, .. } => {
                    for f in fields.iter() {
                        collect_ty_deps(f.ty, wl);
                    }
                }
                TyDef::Enum { variants } => {
                    for v in variants.iter() {
                        for f in v.fields.iter() {
                            collect_ty_deps(f.ty, wl);
                        }
                    }
                }
                TyDef::Prim(_) => {}
            }
            if let Some(invs) = checked.struct_invariants.get(&con) {
                for local in invs.locals.iter() {
                    collect_ty_deps(local.ty, wl);
                }
                for cl in &invs.clauses {
                    collect_expr_deps(&cl.expr, wl);
                }
                for tr in &invs.transitions {
                    collect_expr_deps(&tr.expr, wl);
                }
            }
            continue;
        }
        if let Some(ctx_id) = wl.ctx_type_queue.pop() {
            for &(tid, bty) in checked.tables.ctx_type(ctx_id).bindings.iter() {
                wl.push_trait(tid);
                collect_ty_deps(bty, wl);
            }
            continue;
        }
        break;
    }
}

fn collect_ty_deps(ty: Ty, wl: &mut DepWorklist) {
    match ty.kind() {
        TyKind::Con(con, args) => {
            wl.push_tycon(*con);
            for &arg in *args {
                collect_ty_deps(arg, wl);
            }
        }
        TyKind::Array(elem) => collect_ty_deps(*elem, wl),
        TyKind::Tuple(elems) => {
            for &e in *elems {
                collect_ty_deps(e, wl);
            }
        }
        TyKind::Fn(params, ret) => {
            for &p in *params {
                collect_ty_deps(p, wl);
            }
            collect_ty_deps(*ret, wl);
        }
        TyKind::Ctx(ctx_id, args) => {
            wl.push_ctx_type(*ctx_id);
            for &arg in *args {
                collect_ty_deps(arg, wl);
            }
        }
        TyKind::Var(_) | TyKind::Param(_) | TyKind::Unit | TyKind::SelfTy | TyKind::Error => {}
    }
}

fn collect_contracts_deps(fc: &FnContracts, wl: &mut DepWorklist) {
    for local in fc.locals.iter() {
        collect_ty_deps(local.ty, wl);
    }
    for req in &fc.requires {
        collect_expr_deps(&req.expr, wl);
    }
    for ens in &fc.ensures {
        collect_expr_deps(&ens.expr, wl);
    }
    for oc in &fc.on_crash {
        collect_expr_deps(&oc.expr, wl);
    }
    if let Some(rec) = &fc.recurses {
        collect_expr_deps(&rec.expr, wl);
    }
    if let Some(term) = &fc.terminates {
        collect_expr_deps(&term.expr, wl);
    }
}

fn collect_pattern_deps(pat: &Pattern, wl: &mut DepWorklist) {
    collect_ty_deps(pat.ty, wl);
    match &pat.kind {
        typed::PatKind::Tuple(elems) => {
            for e in elems {
                collect_pattern_deps(e, wl);
            }
        }
        typed::PatKind::Bind { sub: Some(sub), .. } => {
            collect_pattern_deps(sub, wl);
        }
        typed::PatKind::Struct { con, fields } => {
            wl.push_tycon(*con);
            for fp in fields {
                collect_pattern_deps(&fp.pattern, wl);
            }
        }
        typed::PatKind::Variant { con, fields, .. } => {
            wl.push_tycon(*con);
            for fp in fields {
                collect_pattern_deps(&fp.pattern, wl);
            }
        }
        typed::PatKind::Array { elem, elems, .. } => {
            collect_ty_deps(*elem, wl);
            for e in elems {
                collect_pattern_deps(e, wl);
            }
        }
        typed::PatKind::Or(alts) => {
            for a in alts {
                collect_pattern_deps(a, wl);
            }
        }
        typed::PatKind::Wild
        | typed::PatKind::Bind { sub: None, .. }
        | typed::PatKind::Int(..)
        | typed::PatKind::Float(_)
        | typed::PatKind::Number { .. }
        | typed::PatKind::Str(_)
        | typed::PatKind::Char(_)
        | typed::PatKind::Bool(_)
        | typed::PatKind::Unit
        | typed::PatKind::Error => {}
    }
}

fn collect_expr_deps(expr: &Expr, wl: &mut DepWorklist) {
    collect_ty_deps(expr.ty, wl);
    match &expr.kind {
        ExprKind::FnRef(callee) => {
            wl.push_fn(callee.id);
            for &t in &callee.targs {
                collect_ty_deps(t, wl);
            }
        }
        ExprKind::CallFn { func, args } => {
            wl.push_fn(func.id);
            for &t in &func.targs {
                collect_ty_deps(t, wl);
            }
            for a in args {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::CallValue { callee, args } => {
            collect_expr_deps(callee, wl);
            for a in args {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::CallTrait {
            trait_id,
            recv,
            targs,
            args,
            ..
        } => {
            wl.push_trait(*trait_id);
            collect_ty_deps(*recv, wl);
            for &t in targs.iter() {
                collect_ty_deps(t, wl);
            }
            for a in args {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::StructLit { con, targs, fields } => {
            wl.push_tycon(*con);
            for &t in targs {
                collect_ty_deps(t, wl);
            }
            for f in fields {
                collect_expr_deps(f, wl);
            }
        }
        ExprKind::StructUpdate { con, base, updates } => {
            wl.push_tycon(*con);
            collect_expr_deps(base, wl);
            for (_, v) in updates {
                collect_expr_deps(v, wl);
            }
        }
        ExprKind::EnumLit {
            con, targs, args, ..
        } => {
            wl.push_tycon(*con);
            for &t in targs {
                collect_ty_deps(t, wl);
            }
            for a in args {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::Array { elem, elems } => {
            collect_ty_deps(*elem, wl);
            for e in elems {
                collect_expr_deps(e, wl);
            }
        }
        ExprKind::Tuple(elems) | ExprKind::Loop { entries: elems } => {
            for e in elems {
                collect_expr_deps(e, wl);
            }
        }
        ExprKind::Index { base, index, elem } => {
            collect_ty_deps(*elem, wl);
            collect_expr_deps(base, wl);
            collect_expr_deps(index, wl);
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match s {
                    Stmt::Let { pattern, value, .. } => {
                        collect_pattern_deps(pattern, wl);
                        collect_expr_deps(value, wl);
                    }
                    Stmt::Expr(value) => collect_expr_deps(value, wl),
                }
            }
            if let Some(t) = tail {
                collect_expr_deps(t, wl);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            collect_expr_deps(cond, wl);
            collect_expr_deps(then, wl);
            collect_expr_deps(else_, wl);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_deps(scrutinee, wl);
            for arm in arms {
                collect_pattern_deps(&arm.pattern, wl);
                if let Some(g) = &arm.guard {
                    collect_expr_deps(g, wl);
                }
                collect_expr_deps(&arm.body, wl);
            }
        }
        ExprKind::Lambda { body, .. }
        | ExprKind::Unary { arg: body, .. }
        | ExprKind::Field { base: body, .. }
        | ExprKind::TupleIndex { base: body, .. }
        | ExprKind::Try { base: body, .. }
        | ExprKind::CtxGet { base: body, .. }
        | ExprKind::Old(body) => collect_expr_deps(body, wl),
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            collect_expr_deps(lhs, wl);
            collect_expr_deps(rhs, wl);
        }
        ExprKind::Forall(q) => {
            collect_ty_deps(q.var_ty, wl);
            if let Some(c) = &q.cond {
                collect_expr_deps(c, wl);
            }
            collect_expr_deps(&q.body, wl);
        }
        ExprKind::Prim { args, .. } => {
            for a in args.iter() {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::Template { parts } => {
            for p in parts {
                if let TemplatePart::Hole(h) | TemplatePart::Shown { value: h, .. } = p {
                    collect_expr_deps(h, wl);
                }
            }
        }
        ExprKind::CtxLit { bindings, .. } => {
            for (_, e) in bindings {
                collect_expr_deps(e, wl);
            }
        }
        ExprKind::CtxCall { ctor, .. } => {
            wl.push_fn(*ctor);
        }
        ExprKind::Const(cid) => {
            wl.push_const(*cid);
        }
        ExprKind::Intrinsic { targs, args, .. } => {
            for &t in targs.iter() {
                collect_ty_deps(t, wl);
            }
            for a in args {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::CallFunc { args, .. }
        | ExprKind::Continue { args, .. }
        | ExprKind::Closure { env: args, .. } => {
            for a in args {
                collect_expr_deps(a, wl);
            }
        }
        ExprKind::Int(_, _)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::FuncRef(_)
        | ExprKind::Error => {}
    }
}

fn format_obligation(ob: &ObligationRecord, out: &mut String) {
    use std::fmt::Write as _;
    let _ = write!(
        out,
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        ob.kind,
        ob.engine,
        ob.status.as_str(),
        ob.executability.as_str(),
        ob.span.file.0,
        ob.span.start,
        ob.span.end,
        hex_encode(&ob.item),
        hex_encode(&ob.label),
    );
    if !ob.assumptions.is_empty() {
        out.push('\t');
        for (i, a) in ob.assumptions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&hex_encode(a));
        }
    }
}

fn parse_obligation(line: &str) -> Option<ObligationRecord> {
    let mut parts = line.split('\t');
    let kind = intern_kind(parts.next()?)?;
    let engine = intern_engine(parts.next()?)?;
    let status = match parts.next()? {
        "proved" => ObligationStatus::Proved,
        "refuted" => ObligationStatus::Refuted,
        _ => return None,
    };
    let executability = match parts.next()? {
        "executable" => Executability::Executable,
        "proof_only" => Executability::ProofOnly,
        _ => return None,
    };
    let file_id: u32 = parts.next()?.parse().ok()?;
    let start: u32 = parts.next()?.parse().ok()?;
    let end: u32 = parts.next()?.parse().ok()?;
    let item = hex_decode(parts.next()?)?;
    let label = hex_decode(parts.next()?)?;
    let mut assumptions = Vec::new();
    if let Some(raw_assumptions) = parts.next() {
        for part in raw_assumptions.split(',') {
            assumptions.push(hex_decode(part)?);
        }
    }
    parts.next().is_none().then_some(ObligationRecord {
        item,
        kind,
        label,
        engine,
        status,
        executability,
        span: Span {
            file: FileId(file_id),
            start,
            end,
        },
        counterexample: None,
        assumptions,
    })
}

fn intern_kind(s: &str) -> Option<&'static str> {
    match s {
        "ensures" => Some("ensures"),
        "transition" => Some("transition"),
        "onCrash" => Some("onCrash"),
        "decreases" => Some("decreases"),
        "body" => Some("body"),
        "invariant" => Some("invariant"),
        "requires" => Some("requires"),
        _ => None,
    }
}

fn intern_engine(s: &str) -> Option<&'static str> {
    match s {
        "native" => Some("native"),
        "lean" => Some("lean"),
        _ => None,
    }
}

fn hex_encode(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(s.len().saturating_mul(2));
    for b in s.as_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode(s: &str) -> Option<String> {
    let (pairs, rem) = s.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi_b, lo_b] in pairs {
        let hi = hex_nibble(hi_b)?;
        let lo = hex_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b.saturating_sub(b'0')),
        b'a'..=b'f' => Some(b.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Some(b.saturating_sub(b'A').saturating_add(10)),
        _ => None,
    }
}

fn sort_fns(checked: &Checked, set: HashSet<FnId>) -> Vec<FnId> {
    let mut fns: Vec<FnId> = set.into_iter().collect();
    fns.sort_by(|a, b| {
        let fa = checked.tables.fn_info(*a);
        let fb = checked.tables.fn_info(*b);
        fa.name
            .cmp(&fb.name)
            .then_with(|| fa.module.index().cmp(&fb.module.index()))
            .then_with(|| a.index().cmp(&b.index()))
    });
    fns
}

fn sort_consts(checked: &Checked, set: HashSet<ConstId>) -> Vec<ConstId> {
    let mut consts: Vec<ConstId> = set.into_iter().collect();
    consts.sort_by(|a, b| {
        let ca = checked.tables.const_(*a);
        let cb = checked.tables.const_(*b);
        ca.name
            .cmp(&cb.name)
            .then_with(|| ca.module.index().cmp(&cb.module.index()))
            .then_with(|| a.index().cmp(&b.index()))
    });
    consts
}

fn sort_tycons(checked: &Checked, set: HashSet<TyConId>) -> Vec<TyConId> {
    let mut tycons: Vec<TyConId> = set.into_iter().collect();
    tycons.sort_by(|a, b| {
        let ta = checked.tables.tycon(*a);
        let tb = checked.tables.tycon(*b);
        ta.name
            .cmp(&tb.name)
            .then_with(|| ta.module.index().cmp(&tb.module.index()))
            .then_with(|| a.index().cmp(&b.index()))
    });
    tycons
}

fn sort_traits(checked: &Checked, set: HashSet<TraitId>) -> Vec<TraitId> {
    let mut traits: Vec<TraitId> = set.into_iter().collect();
    traits.sort_by_key(|&a| {
        let ta = checked.tables.trait_(a);
        (ta.name.clone(), ta.module.index(), a.index())
    });
    traits
}

fn hash_fn_generics(checked: &Checked, fid: FnId, h: &mut Sha256) {
    let info = checked.tables.fn_info(fid);
    h.update(b":generics:");
    for g in info.generics.iter() {
        h.update(g.name.as_bytes());
        h.update(b":");
        for &tid in &g.bounds {
            let tr = checked.tables.trait_(tid);
            h.update(
                format!(
                    "t{}:{}:{},",
                    tr.module.index(),
                    tr.name,
                    u8::from(tr.is_effect)
                )
                .as_bytes(),
            );
        }
        h.update(b";");
    }
}

fn hash_stdlib_modules(checked: &Checked, h: &mut Sha256) {
    for m in [
        checked.list_module,
        checked.str_module,
        checked.set_module,
        checked.map_module,
        checked.option_module,
        checked.result_module,
        checked.fs_module,
        checked.path_module,
    ] {
        h.update(format!("{m:?};").as_bytes());
    }
}

fn fn_qual_key(checked: &Checked, fid: FnId) -> String {
    let info = checked.tables.fn_info(fid);
    let self_tag = info
        .self_ty
        .map(|c| {
            let tc = checked.tables.tycon(c);
            format!("s{}:{}", tc.module.index(), tc.name)
        })
        .unwrap_or_default();
    let trait_tag = info
        .impl_of
        .map(|(tid, _)| {
            let tr = checked.tables.trait_(tid);
            format!("t{}:{}", tr.module.index(), tr.name)
        })
        .unwrap_or_default();
    format!(
        "m{}:{}:{}:{}",
        info.module.index(),
        self_tag,
        trait_tag,
        info.name
    )
}

fn hash_fn_sig(checked: &Checked, fid: FnId, h: &mut Sha256) {
    let info = checked.tables.fn_info(fid);
    h.update(format!("{:?}", info.ret).as_bytes());
    h.update(b"\0");
    for p in &info.params {
        h.update(format!("{:?}:{:?};", p.ty, p.role).as_bytes());
    }
    h.update(b"\0");
}

fn hash_body(body: &typed::Body) -> String {
    let mut h = Sha256::new();
    for local in body.locals.iter() {
        h.update(format!("{:?};", local.ty).as_bytes());
    }
    h.update(b"\0");
    h.update(format!("{:?}", body.expr).as_bytes());
    h.finish()
}

fn hash_unfolded_fn(
    checked: &Checked,
    fid: FnId,
    body: &typed::Body,
    cycles: &LemmaCycles,
) -> String {
    let mut h = Sha256::new();
    hash_stdlib_modules(checked, &mut h);
    let info = checked.tables.fn_info(fid);
    h.update(&[
        u8::from(info.is_lemma),
        u8::from(cycles.is_unmeasured_cycle(fid)),
        u8::from(cycles.may_not_terminate(fid)),
    ]);
    hash_fn_sig(checked, fid, &mut h);
    h.update(hash_body(body).as_bytes());
    hash_fn_generics(checked, fid, &mut h);
    if let Some(fc) = checked.fn_contracts.get(&fid) {
        h.update(b":contracts:");
        h.update(format!("{fc:?}").as_bytes());
    }
    let mut wl = DepWorklist::default();
    collect_ty_deps(info.ret, &mut wl);
    for p in &info.params {
        collect_ty_deps(p.ty, &mut wl);
    }
    collect_expr_deps(&body.expr, &mut wl);
    expand_worklist(checked, None, &mut wl);

    for const_id in sort_consts(checked, wl.visited_consts) {
        for init in checked.consts.get(&const_id).iter() {
            h.update(b":const:");
            h.update(format!("{init:?}").as_bytes());
        }
    }

    for cid in sort_fns(checked, wl.visited_fns) {
        h.update(&[
            u8::from(cycles.is_unmeasured_cycle(cid)),
            u8::from(cycles.may_not_terminate(cid)),
            u8::from(checked.bodies.contains_key(&cid)),
            u8::from(checked.tables.fn_info(cid).is_lemma),
        ]);
        hash_fn_sig(checked, cid, &mut h);
        hash_fn_generics(checked, cid, &mut h);
        if let Some(cfc) = checked.fn_contracts.get(&cid) {
            h.update(b":callee_contract:");
            h.update(fn_qual_key(checked, cid).as_bytes());
            h.update(format!("{cfc:?}").as_bytes());
        }
    }

    for con in sort_tycons(checked, wl.visited_tycons) {
        hash_tycon_summary(checked, con, b":tycon:", &mut h);
    }

    for tid in sort_traits(checked, wl.visited_traits) {
        let tr = checked.tables.trait_(tid);
        h.update(b":trait:");
        h.update(
            format!(
                "t{}:{}:{}",
                tr.module.index(),
                tr.name,
                u8::from(tr.is_effect)
            )
            .as_bytes(),
        );
    }
    h.finish()
}

fn find_fn_hash_by_qual_key(
    checked: &Checked,
    qual_key: &str,
    cycles: &LemmaCycles,
) -> Option<String> {
    for (fid, body) in &checked.bodies {
        if fn_qual_key(checked, fid) == qual_key {
            return Some(hash_unfolded_fn(checked, fid, body, cycles));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obligation_roundtrip_preserves_transition_and_span() {
        let ob = ObligationRecord {
            item: "step".to_string(),
            kind: "transition",
            label: "1".to_string(),
            engine: "native",
            status: ObligationStatus::Proved,
            executability: Executability::ProofOnly,
            span: Span {
                file: FileId(7),
                start: 42,
                end: 99,
            },
            counterexample: None,
            assumptions: vec![
                "requires:step".to_string(),
                "struct_invariant:S".to_string(),
            ],
        };
        let mut encoded = String::new();
        format_obligation(&ob, &mut encoded);
        let decoded = parse_obligation(&encoded).expect("valid encoded obligation");
        assert_eq!(decoded.item, ob.item);
        assert_eq!(decoded.kind, ob.kind);
        assert_eq!(decoded.label, ob.label);
        assert_eq!(decoded.engine, ob.engine);
        assert_eq!(decoded.status, ob.status);
        assert_eq!(decoded.executability, ob.executability);
        assert_eq!(decoded.span, ob.span);
        assert_eq!(decoded.counterexample, None);
        assert_eq!(decoded.assumptions, ob.assumptions);
    }

    #[test]
    fn parse_obligation_rejects_corrupted_or_unknown_entries() {
        assert!(parse_obligation("").is_none());
        assert!(parse_obligation("unknown\tnative\tproved\texecutable\t0\t0\t0\t61\t31").is_none());
        assert!(parse_obligation("body\tnative\tproved\texecutable\t0\t0\t0\tzz\t31").is_none());
    }
}
