//! Dependency-aware modular verification cache.
//!
//! Each verified function is keyed by its lowered IR, its own contracts,
//! referenced struct invariants/transitions, and ONLY the signatures and
//! contracts of callees it uses modularly. Any definition whose body was
//! unfolded during verification is recorded alongside the entry so a body edit
//! invalidates dependent proofs, while a contract-preserving body edit on a
//! non-unfolded callee preserves caller proofs.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use buri_hash::build::sha256::Sha256;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed;
use buri_semantics::compiler::semantics::types::{FnId, TyKind};

use crate::cycles::{collect_callees, LemmaCycles};
use crate::report::{ObligationRecord, ObligationStatus};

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
        let mut deps = Vec::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("unfolded:") {
                let (name, hash) = rest.split_once('=')?;
                deps.push((name.to_string(), hash.to_string()));
            }
        }
        // Validate every recorded unfolded definition body still matches.
        for (name, expected_hash) in deps {
            let current = find_fn_body_hash_by_name(checked, &name)?;
            if current != expected_hash {
                return None;
            }
        }
        Some(proved_obligations_for(checked, fid))
    }

    pub fn store(
        &self,
        checked: &Checked,
        fid: FnId,
        body: &typed::Body,
        cycles: &LemmaCycles,
        unfolded_fns: &HashSet<FnId>,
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
        let mut content = String::from("ok\n");
        for (name, h) in deps {
            content.push_str("unfolded:");
            content.push_str(&name);
            content.push('=');
            content.push_str(&h);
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
        h.update(b"buri-verify-cache-v1\0");
        h.update(self.toolchain_id.as_bytes());
        h.update(b"\0");

        let info = checked.tables.fn_info(fid);
        h.update(info.name.as_bytes());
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
        for cid in sorted_callees {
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

        // Hash struct invariants/transitions for return and parameter structs.
        let mut struct_cons = HashSet::new();
        if let TyKind::Con(c, _) = info.ret.kind() {
            struct_cons.insert(*c);
        }
        for p in &info.params {
            if let TyKind::Con(c, _) = p.ty.kind() {
                struct_cons.insert(*c);
            }
        }
        let mut sorted_cons: Vec<_> = struct_cons.into_iter().collect();
        sorted_cons.sort_by_key(|c| checked.tables.tycon(*c).name.clone());
        for con in sorted_cons {
            if let Some(invs) = checked.struct_invariants.get(&con) {
                h.update(b"struct:");
                h.update(format!("{invs:?}").as_bytes());
            }
        }

        h.finish()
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

fn proved_obligations_for(checked: &Checked, fid: FnId) -> Vec<ObligationRecord> {
    let fn_info = checked.tables.fn_info(fid);
    let item = fn_info.name.clone();
    let mut obligations = Vec::new();
    if let Some(fc) = checked.fn_contracts.get(&fid) {
        for (idx, ens) in fc.ensures.iter().enumerate() {
            let label = ens
                .name
                .clone()
                .unwrap_or_else(|| idx.saturating_add(1).to_string());
            obligations.push(ObligationRecord {
                item: item.clone(),
                kind: "ensures",
                label,
                engine: "native",
                status: ObligationStatus::Proved,
                executability: crate::extract::classify_executability(checked, &ens.expr),
                span: ens.span,
                counterexample: None,
            });
        }
        if let Some(rec) = &fc.recurses {
            let label = rec.name.clone().unwrap_or_else(|| "1".to_string());
            obligations.push(ObligationRecord {
                item: item.clone(),
                kind: "decreases",
                label,
                engine: "native",
                status: ObligationStatus::Proved,
                executability: crate::report::Executability::Executable,
                span: rec.span,
                counterexample: None,
            });
        }
    }
    if obligations.is_empty() {
        obligations.push(ObligationRecord {
            item,
            kind: "body",
            label: "1".to_string(),
            engine: "native",
            status: ObligationStatus::Proved,
            executability: crate::report::Executability::Executable,
            span: fn_info.span,
            counterexample: None,
        });
    }
    obligations
}
