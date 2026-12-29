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
use buri_semantics::compiler::semantics::types::{FnId, Ty, TyConId, TyDef, TyKind};

use crate::cycles::{collect_callees, LemmaCycles};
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
        if lines.next() != Some("ok-v2") {
            return None;
        }
        let mut deps = Vec::new();
        let mut obligations = Vec::new();
        for line in lines {
            if let Some(rest) = line.strip_prefix("unfolded:") {
                let (name, hash) = rest.split_once('=')?;
                deps.push((name.to_string(), hash.to_string()));
            } else if let Some(rest) = line.strip_prefix("obligation:") {
                obligations.push(parse_obligation(rest)?);
            } else if !line.is_empty() {
                return None;
            }
        }
        if obligations.is_empty() {
            return None;
        }
        // Validate every recorded unfolded definition body still matches.
        for (name, expected_hash) in deps {
            let current = find_fn_body_hash_by_name(checked, &name)?;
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
            let info = checked.tables.fn_info(ufid);
            deps.extend(
                checked
                    .bodies
                    .get(&ufid)
                    .map(|ubody| (info.name.clone(), hash_body(ubody))),
            );
        }
        let mut content = String::from("ok-v2\n");
        for (name, h) in deps {
            content.push_str("unfolded:");
            content.push_str(&name);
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
        h.update(b"buri-verify-cache-v2\0");
        h.update(self.toolchain_id.as_bytes());
        h.update(b"\0");

        let info = checked.tables.fn_info(fid);
        h.update(info.name.as_bytes());
        h.update(b"\0");
        h.update(format!("{:?}", info.span).as_bytes());
        h.update(b"\0");
        h.update(hash_body(body).as_bytes());
        h.update(b"\0");

        if let Some(fc) = checked.fn_contracts.get(&fid) {
            h.update(format!("{fc:?}").as_bytes());
        }
        h.update(b"\0");

        // Hash direct callees' signatures and contracts ONLY (modular caching).
        let mut callees = HashSet::new();
        collect_callees(&body.expr, &mut callees);
        let mut sorted_callees: Vec<FnId> = callees.into_iter().collect();
        sorted_callees.sort_by(|a, b| {
            checked
                .tables
                .fn_info(*a)
                .name
                .cmp(&checked.tables.fn_info(*b).name)
        });
        for &cid in &sorted_callees {
            let cinfo = checked.tables.fn_info(cid);
            h.update(b"callee:");
            h.update(cinfo.name.as_bytes());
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

        // Hash invariants and transitions for the transitive closure of ALL
        // types reachable from the signature, locals, body expressions,
        // contracts, direct callees, and nested container/struct/enum fields.
        let reachable_cons = collect_reachable_tycons(checked, fid, body, &sorted_callees);
        for con in reachable_cons {
            if let Some(invs) = checked.struct_invariants.get(&con) {
                let tycon = checked.tables.tycon(con);
                h.update(b"struct:");
                h.update(tycon.name.as_bytes());
                h.update(b":");
                h.update(format!("{invs:?}").as_bytes());
            }
        }

        h.finish()
    }
}

/// Compute the deterministic transitive closure of all nominal `TyConId`s
/// reachable from `fid`'s signature, locals, body, contracts, and direct
/// callees, expanding struct fields, enum variant payloads, generic arguments,
/// and struct invariant/transition expressions.
fn collect_reachable_tycons(
    checked: &Checked,
    fid: FnId,
    body: &typed::Body,
    sorted_callees: &[FnId],
) -> Vec<TyConId> {
    let mut visited: HashSet<TyConId> = HashSet::new();
    let mut worklist: Vec<TyConId> = Vec::new();

    let info = checked.tables.fn_info(fid);
    collect_ty_tycons(info.ret, &mut visited, &mut worklist);
    for p in &info.params {
        collect_ty_tycons(p.ty, &mut visited, &mut worklist);
    }
    for local in body.locals.iter() {
        collect_ty_tycons(local.ty, &mut visited, &mut worklist);
    }
    collect_expr_tycons(&body.expr, &mut visited, &mut worklist);
    if let Some(fc) = checked.fn_contracts.get(&fid) {
        collect_contracts_tycons(fc, &mut visited, &mut worklist);
    }
    for &cid in sorted_callees {
        let cinfo = checked.tables.fn_info(cid);
        collect_ty_tycons(cinfo.ret, &mut visited, &mut worklist);
        for p in &cinfo.params {
            collect_ty_tycons(p.ty, &mut visited, &mut worklist);
        }
        if let Some(cfc) = checked.fn_contracts.get(&cid) {
            collect_contracts_tycons(cfc, &mut visited, &mut worklist);
        }
    }

    // Expand every discovered nominal type transitively through its fields,
    // enum variants, and attached invariant/transition expressions.
    while let Some(con) = worklist.pop() {
        match &checked.tables.tycon(con).def {
            TyDef::Struct { fields, .. } => {
                for f in fields.iter() {
                    collect_ty_tycons(f.ty, &mut visited, &mut worklist);
                }
            }
            TyDef::Enum { variants } => {
                for v in variants.iter() {
                    for f in v.fields.iter() {
                        collect_ty_tycons(f.ty, &mut visited, &mut worklist);
                    }
                }
            }
            TyDef::Prim(_) => {}
        }
        if let Some(invs) = checked.struct_invariants.get(&con) {
            for local in invs.locals.iter() {
                collect_ty_tycons(local.ty, &mut visited, &mut worklist);
            }
            for cl in &invs.clauses {
                collect_expr_tycons(&cl.expr, &mut visited, &mut worklist);
            }
            for tr in &invs.transitions {
                collect_expr_tycons(&tr.expr, &mut visited, &mut worklist);
            }
        }
    }

    let mut sorted_cons: Vec<TyConId> = visited.into_iter().collect();
    sorted_cons.sort_by(|a, b| {
        let ta = checked.tables.tycon(*a);
        let tb = checked.tables.tycon(*b);
        ta.name
            .cmp(&tb.name)
            .then_with(|| ta.module.index().cmp(&tb.module.index()))
            .then_with(|| a.index().cmp(&b.index()))
    });
    sorted_cons
}

fn push_tycon(con: TyConId, visited: &mut HashSet<TyConId>, worklist: &mut Vec<TyConId>) {
    if visited.insert(con) {
        worklist.push(con);
    }
}

fn collect_ty_tycons(ty: Ty, visited: &mut HashSet<TyConId>, worklist: &mut Vec<TyConId>) {
    match ty.kind() {
        TyKind::Con(con, args) => {
            push_tycon(*con, visited, worklist);
            for &arg in *args {
                collect_ty_tycons(arg, visited, worklist);
            }
        }
        TyKind::Array(elem) => collect_ty_tycons(*elem, visited, worklist),
        TyKind::Tuple(elems) => {
            for &e in *elems {
                collect_ty_tycons(e, visited, worklist);
            }
        }
        TyKind::Fn(params, ret) => {
            for &p in *params {
                collect_ty_tycons(p, visited, worklist);
            }
            collect_ty_tycons(*ret, visited, worklist);
        }
        TyKind::Ctx(_, args) => {
            for &arg in *args {
                collect_ty_tycons(arg, visited, worklist);
            }
        }
        TyKind::Var(_) | TyKind::Param(_) | TyKind::Unit | TyKind::SelfTy | TyKind::Error => {}
    }
}

fn collect_contracts_tycons(
    fc: &FnContracts,
    visited: &mut HashSet<TyConId>,
    worklist: &mut Vec<TyConId>,
) {
    for local in fc.locals.iter() {
        collect_ty_tycons(local.ty, visited, worklist);
    }
    for req in &fc.requires {
        collect_expr_tycons(&req.expr, visited, worklist);
    }
    for ens in &fc.ensures {
        collect_expr_tycons(&ens.expr, visited, worklist);
    }
    for oc in &fc.on_crash {
        collect_expr_tycons(&oc.expr, visited, worklist);
    }
    if let Some(rec) = &fc.recurses {
        collect_expr_tycons(&rec.expr, visited, worklist);
    }
    if let Some(term) = &fc.terminates {
        collect_expr_tycons(&term.expr, visited, worklist);
    }
}

fn collect_pattern_tycons(
    pat: &Pattern,
    visited: &mut HashSet<TyConId>,
    worklist: &mut Vec<TyConId>,
) {
    collect_ty_tycons(pat.ty, visited, worklist);
    match &pat.kind {
        typed::PatKind::Tuple(elems) => {
            for e in elems {
                collect_pattern_tycons(e, visited, worklist);
            }
        }
        typed::PatKind::Bind { sub: Some(sub), .. } => {
            collect_pattern_tycons(sub, visited, worklist);
        }
        typed::PatKind::Struct { con, fields } => {
            push_tycon(*con, visited, worklist);
            for fp in fields {
                collect_pattern_tycons(&fp.pattern, visited, worklist);
            }
        }
        typed::PatKind::Variant { con, fields, .. } => {
            push_tycon(*con, visited, worklist);
            for fp in fields {
                collect_pattern_tycons(&fp.pattern, visited, worklist);
            }
        }
        typed::PatKind::Array { elem, elems, .. } => {
            collect_ty_tycons(*elem, visited, worklist);
            for e in elems {
                collect_pattern_tycons(e, visited, worklist);
            }
        }
        typed::PatKind::Or(alts) => {
            for a in alts {
                collect_pattern_tycons(a, visited, worklist);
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

fn collect_expr_tycons(expr: &Expr, visited: &mut HashSet<TyConId>, worklist: &mut Vec<TyConId>) {
    collect_ty_tycons(expr.ty, visited, worklist);
    match &expr.kind {
        ExprKind::FnRef(callee) => {
            for &t in &callee.targs {
                collect_ty_tycons(t, visited, worklist);
            }
        }
        ExprKind::CallFn { func, args } => {
            for &t in &func.targs {
                collect_ty_tycons(t, visited, worklist);
            }
            for a in args {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::CallValue { callee, args } => {
            collect_expr_tycons(callee, visited, worklist);
            for a in args {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::CallTrait {
            recv, targs, args, ..
        } => {
            collect_ty_tycons(*recv, visited, worklist);
            for &t in targs.iter() {
                collect_ty_tycons(t, visited, worklist);
            }
            for a in args {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::StructLit { con, targs, fields } => {
            push_tycon(*con, visited, worklist);
            for &t in targs {
                collect_ty_tycons(t, visited, worklist);
            }
            for f in fields {
                collect_expr_tycons(f, visited, worklist);
            }
        }
        ExprKind::StructUpdate { con, base, updates } => {
            push_tycon(*con, visited, worklist);
            collect_expr_tycons(base, visited, worklist);
            for (_, v) in updates {
                collect_expr_tycons(v, visited, worklist);
            }
        }
        ExprKind::EnumLit {
            con, targs, args, ..
        } => {
            push_tycon(*con, visited, worklist);
            for &t in targs {
                collect_ty_tycons(t, visited, worklist);
            }
            for a in args {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::Array { elem, elems } => {
            collect_ty_tycons(*elem, visited, worklist);
            for e in elems {
                collect_expr_tycons(e, visited, worklist);
            }
        }
        ExprKind::Tuple(elems) | ExprKind::Loop { entries: elems } => {
            for e in elems {
                collect_expr_tycons(e, visited, worklist);
            }
        }
        ExprKind::Index { base, index, elem } => {
            collect_ty_tycons(*elem, visited, worklist);
            collect_expr_tycons(base, visited, worklist);
            collect_expr_tycons(index, visited, worklist);
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match s {
                    Stmt::Let { pattern, value, .. } => {
                        collect_pattern_tycons(pattern, visited, worklist);
                        collect_expr_tycons(value, visited, worklist);
                    }
                    Stmt::Expr(value) => collect_expr_tycons(value, visited, worklist),
                }
            }
            if let Some(t) = tail {
                collect_expr_tycons(t, visited, worklist);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            collect_expr_tycons(cond, visited, worklist);
            collect_expr_tycons(then, visited, worklist);
            collect_expr_tycons(else_, visited, worklist);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_tycons(scrutinee, visited, worklist);
            for arm in arms {
                collect_pattern_tycons(&arm.pattern, visited, worklist);
                if let Some(g) = &arm.guard {
                    collect_expr_tycons(g, visited, worklist);
                }
                collect_expr_tycons(&arm.body, visited, worklist);
            }
        }
        ExprKind::Lambda { body, .. }
        | ExprKind::Unary { arg: body, .. }
        | ExprKind::Field { base: body, .. }
        | ExprKind::TupleIndex { base: body, .. }
        | ExprKind::Try { base: body, .. }
        | ExprKind::CtxGet { base: body, .. }
        | ExprKind::Old(body) => collect_expr_tycons(body, visited, worklist),
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            collect_expr_tycons(lhs, visited, worklist);
            collect_expr_tycons(rhs, visited, worklist);
        }
        ExprKind::Forall(q) => {
            collect_ty_tycons(q.var_ty, visited, worklist);
            if let Some(c) = &q.cond {
                collect_expr_tycons(c, visited, worklist);
            }
            collect_expr_tycons(&q.body, visited, worklist);
        }
        ExprKind::Prim { args, .. } => {
            for a in args.iter() {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::Template { parts } => {
            for p in parts {
                if let TemplatePart::Hole(h) | TemplatePart::Shown { value: h, .. } = p {
                    collect_expr_tycons(h, visited, worklist);
                }
            }
        }
        ExprKind::CtxLit { bindings, .. } => {
            for (_, e) in bindings {
                collect_expr_tycons(e, visited, worklist);
            }
        }
        ExprKind::Intrinsic { targs, args, .. } => {
            for &t in targs.iter() {
                collect_ty_tycons(t, visited, worklist);
            }
            for a in args {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::CallFunc { args, .. }
        | ExprKind::Continue { args, .. }
        | ExprKind::Closure { env: args, .. } => {
            for a in args {
                collect_expr_tycons(a, visited, worklist);
            }
        }
        ExprKind::Int(_, _)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::Const(_)
        | ExprKind::FuncRef(_)
        | ExprKind::CtxCall { .. }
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
    if parts.next().is_some() {
        return None;
    }
    Some(ObligationRecord {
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

fn hash_body(body: &typed::Body) -> String {
    let mut h = Sha256::new();
    h.update(format!("{:?}", body.expr).as_bytes());
    h.finish()
}

fn find_fn_body_hash_by_name(checked: &Checked, name: &str) -> Option<String> {
    for (fid, body) in &checked.bodies {
        if checked.tables.fn_info(fid).name == name {
            return Some(hash_body(body));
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
    }

    #[test]
    fn parse_obligation_rejects_corrupted_or_unknown_entries() {
        assert!(parse_obligation("").is_none());
        assert!(parse_obligation("unknown\tnative\tproved\texecutable\t0\t0\t0\t61\t31").is_none());
        assert!(parse_obligation("body\tnative\tproved\texecutable\t0\t0\t0\tzz\t31").is_none());
    }
}
