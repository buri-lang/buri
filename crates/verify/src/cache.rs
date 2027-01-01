//! Dev-only closed-IR verification cache.
//!
//! Computes a SHA-256 digest of the complete transitive closure of
//! [`VerificationFunction`], [`VerificationConstant`], and
//! [`VerificationStruct`] IR nodes reachable from a target item. Because the
//! hash covers the entire closed IR directly, any edit to a callee contract,
//! transitive helper body, struct invariant/transition, or referenced constant
//! automatically invalidates the cached digest.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use buri_diagnostics::diagnostics::{FileId, Span};
use buri_hash::build::sha256::Sha256;
use buri_semantics::compiler::semantics::types::{ConstId, FnId, TyConId};

use crate::ir::{
    VerificationCallee, VerificationClause, VerificationConstant, VerificationExpression,
    VerificationExpressionKind, VerificationFunction, VerificationLiteral, VerificationLocal,
    VerificationPattern, VerificationPatternKind, VerificationProgram, VerificationRecurseClause,
    VerificationStruct, VerificationType,
};
use crate::report::{Executability, ObligationRecord, ObligationStatus};

/// Bump whenever verifier semantics or IR hashing rules change.
const CACHE_SCHEMA_VERSION: &str = "buri-verify-closed-ir-v3";

/// Persisted map from verified closed-IR digests (hex-encoded SHA-256) to
/// their exact normalized [`ObligationRecord`]s so warm and cold `--json` runs
/// produce identical output.
#[derive(Clone, Debug, Default)]
pub struct VerifyCache {
    entries: HashMap<String, Vec<ObligationRecord>>,
}

impl VerifyCache {
    pub fn new() -> VerifyCache {
        VerifyCache {
            entries: HashMap::new(),
        }
    }

    pub fn contains(&self, digest: &str) -> bool {
        self.entries.contains_key(digest)
    }

    pub fn get(&self, digest: &str) -> Option<&[ObligationRecord]> {
        self.entries.get(digest).map(Vec::as_slice)
    }

    pub fn insert(&mut self, digest: String, obligations: Vec<ObligationRecord>) {
        self.entries.insert(digest, obligations);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Load a cache file from disk; missing, stale, or corrupt files fail closed
    /// to an empty cache.
    pub fn load(path: &Path) -> VerifyCache {
        let contents = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return VerifyCache::new(),
        };
        let mut lines = contents.lines();
        match lines.next() == Some(CACHE_SCHEMA_VERSION) {
            true => {}
            false => return VerifyCache::new(),
        }
        let mut cache = VerifyCache::new();
        loop {
            let header = match lines.next() {
                Some(h) => h,
                None => break,
            };
            let trimmed = header.trim();
            match trimmed.is_empty() {
                true => continue,
                false => {}
            }
            let parts: Vec<&str> = trimmed.split(' ').collect();
            let (digest, count) = match parts.as_slice() {
                ["D", d, n] => match (
                    d.len() == 64,
                    d.bytes().all(|b| b.is_ascii_hexdigit()),
                    n.parse::<usize>(),
                ) {
                    (true, true, Ok(c)) => ((*d).to_string(), c),
                    _ => return VerifyCache::new(),
                },
                _ => return VerifyCache::new(),
            };
            let mut records = Vec::with_capacity(count);
            for _ in 0..count {
                let line = match lines.next() {
                    Some(l) => l,
                    None => return VerifyCache::new(),
                };
                match decode_obligation(line.trim()) {
                    Some(rec) => records.push(rec),
                    None => return VerifyCache::new(),
                }
            }
            cache.entries.insert(digest, records);
        }
        cache
    }

    /// Save the cache file atomically to disk (best-effort for dev caching).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        match path.parent() {
            Some(parent) => std::fs::create_dir_all(parent)?,
            None => {}
        }
        let mut sorted: Vec<(&str, &[ObligationRecord])> = self
            .entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
        let mut buf = String::new();
        buf.push_str(CACHE_SCHEMA_VERSION);
        buf.push('\n');
        for (digest, records) in sorted {
            let _ = writeln!(buf, "D {digest} {}", records.len());
            for rec in records {
                encode_obligation(&mut buf, rec);
                buf.push('\n');
            }
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, buf)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

fn hex_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_mul(2));
    for b in s.as_bytes() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode(hex: &str) -> Option<String> {
    match hex.len() % 2 {
        0 => {}
        _ => return None,
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(*bytes.get(i)?)?;
        let lo = hex_nibble(*bytes.get(i.saturating_add(1))?)?;
        out.push((hi << 4) | lo);
        i = i.saturating_add(2);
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

fn static_kind(k: &str) -> Option<&'static str> {
    match k {
        "contract" => Some("contract"),
        "decreases" => Some("decreases"),
        "refinement" => Some("refinement"),
        "invariant" => Some("invariant"),
        "ensures" => Some("ensures"),
        "onCrash" => Some("onCrash"),
        _ => None,
    }
}

fn static_engine(e: &str) -> Option<&'static str> {
    match e {
        "builtin" => Some("builtin"),
        "lean" => Some("lean"),
        "inventory" => Some("inventory"),
        _ => None,
    }
}

fn encode_obligation(out: &mut String, rec: &ObligationRecord) {
    let status = rec.status.as_str();
    let exec = rec.executability.as_str();
    let item_hex = hex_encode(&rec.item);
    let label_hex = hex_encode(&rec.label);
    let assumptions_hex: String = match rec.assumptions.is_empty() {
        true => "-".to_string(),
        false => rec
            .assumptions
            .iter()
            .map(|a| hex_encode(a))
            .collect::<Vec<String>>()
            .join(","),
    };
    let _ = write!(
        out,
        "O {} {} {} {} {} {} {} {} {} {}",
        rec.span.file.0,
        rec.span.start,
        rec.span.end,
        status,
        exec,
        rec.kind,
        rec.engine,
        item_hex,
        label_hex,
        assumptions_hex
    );
}

fn decode_obligation(line: &str) -> Option<ObligationRecord> {
    let parts: Vec<&str> = line.split(' ').collect();
    let (file_s, start_s, end_s, status_s, exec_s, kind_s, engine_s, item_h, label_h, assum_h) =
        match parts.as_slice() {
            ["O", f, s, e, st, ex, k, en, i, l, a] => (f, s, e, st, ex, k, en, i, l, a),
            _ => return None,
        };
    let file_id = file_s.parse::<u32>().ok()?;
    let start = start_s.parse::<usize>().ok()?;
    let end = end_s.parse::<usize>().ok()?;
    let status = match *status_s {
        "proved" => ObligationStatus::Proved,
        _ => return None,
    };
    let executability = match *exec_s {
        "executable" => Executability::Executable,
        "proof_only" => Executability::ProofOnly,
        _ => return None,
    };
    let kind = static_kind(kind_s)?;
    let engine = static_engine(engine_s)?;
    let item = hex_decode(item_h)?;
    let label = hex_decode(label_h)?;
    let assumptions = match *assum_h {
        "-" => Vec::new(),
        csv => {
            let mut list = Vec::new();
            for part in csv.split(',') {
                list.push(hex_decode(part)?);
            }
            list
        }
    };
    Some(ObligationRecord {
        item,
        kind,
        label,
        engine,
        status,
        executability,
        span: Span::new(FileId(file_id), start, end),
        counterexample: None,
        assumptions,
    })
}

/// Compute the closed-IR digest for a single function `root_fn`.
pub fn function_digest(program: &VerificationProgram, root_fn: FnId) -> String {
    let mut closure = IrClosure::default();
    closure.visit_function(program, root_fn);
    closure.finish(program, "fn", root_fn.index() as u64)
}

/// Compute the closed-IR digest for a single constant `root_const`.
pub fn constant_digest(program: &VerificationProgram, root_const: ConstId) -> String {
    let mut closure = IrClosure::default();
    closure.visit_constant(program, root_const);
    closure.finish(program, "const", root_const.index() as u64)
}

#[derive(Default)]
struct IrClosure {
    functions: BTreeSet<FnId>,
    constants: BTreeSet<ConstId>,
    structs: BTreeSet<TyConId>,
}

impl IrClosure {
    fn visit_function(&mut self, program: &VerificationProgram, fid: FnId) {
        if !self.functions.insert(fid) {
            return;
        }
        let Some(func) = program.functions.get(&fid) else {
            return;
        };
        for local in &func.locals {
            self.visit_type(program, &local.type_);
        }
        self.visit_type(program, &func.return_type);
        for req in &func.requires {
            self.visit_expr(program, &req.expression);
        }
        for ens in &func.ensures {
            self.visit_expr(program, &ens.expression);
        }
        for oc in &func.on_crash {
            self.visit_expr(program, &oc.expression);
        }
        if let Some(rec) = &func.recurses {
            self.visit_expr(program, &rec.expression);
        }
        if let Some(term) = &func.terminates {
            self.visit_expr(program, &term.expression);
        }
        if let Some(body) = &func.body {
            self.visit_expr(program, body);
        }
    }

    fn visit_constant(&mut self, program: &VerificationProgram, cid: ConstId) {
        if !self.constants.insert(cid) {
            return;
        }
        let c = match program.constants.get(&cid) {
            Some(c) => c,
            None => return,
        };
        for local in &c.locals {
            self.visit_type(program, &local.type_);
        }
        self.visit_type(program, &c.type_);
        self.visit_expr(program, &c.body);
    }

    fn visit_struct(&mut self, program: &VerificationProgram, con: TyConId) {
        if !self.structs.insert(con) {
            return;
        }
        let Some(s) = program.structs.get(&con) else {
            return;
        };
        for local in &s.locals {
            self.visit_type(program, &local.type_);
        }
        for fty in &s.field_types {
            self.visit_type(program, fty);
        }
        for inv in &s.invariants {
            self.visit_expr(program, &inv.expression);
        }
        for tr in &s.transitions {
            self.visit_expr(program, &tr.expression);
        }
    }

    fn visit_type(&mut self, program: &VerificationProgram, ty: &VerificationType) {
        match ty {
            VerificationType::Primitive(_)
            | VerificationType::Parameter(_)
            | VerificationType::Unit
            | VerificationType::SelfType
            | VerificationType::Unknown => {}
            VerificationType::Context { type_arguments, .. } => {
                for arg in type_arguments {
                    self.visit_type(program, arg);
                }
            }
            VerificationType::Tuple(elems) => {
                for e in elems {
                    self.visit_type(program, e);
                }
            }
            VerificationType::Array(elem) => self.visit_type(program, elem),
            VerificationType::Function {
                parameters,
                return_type,
            } => {
                for p in parameters {
                    self.visit_type(program, p);
                }
                self.visit_type(program, return_type);
            }
            VerificationType::Constructed {
                constructor,
                type_arguments,
            } => {
                self.visit_struct(program, *constructor);
                for arg in type_arguments {
                    self.visit_type(program, arg);
                }
            }
        }
    }

    fn visit_pattern(&mut self, program: &VerificationProgram, pat: &VerificationPattern) {
        self.visit_type(program, &pat.type_);
        match &pat.kind {
            VerificationPatternKind::Wildcard
            | VerificationPatternKind::Literal(_)
            | VerificationPatternKind::Unsupported { .. } => {}
            VerificationPatternKind::Bind { subpattern, .. } => match subpattern {
                Some(sub) => self.visit_pattern(program, sub),
                None => {}
            },
            VerificationPatternKind::Tuple(subs) | VerificationPatternKind::Or(subs) => {
                for sub in subs {
                    self.visit_pattern(program, sub);
                }
            }
            VerificationPatternKind::Struct {
                constructor,
                fields,
            }
            | VerificationPatternKind::Variant {
                constructor,
                fields,
                ..
            } => {
                self.visit_struct(program, *constructor);
                for f in fields {
                    self.visit_pattern(program, &f.pattern);
                }
            }
            VerificationPatternKind::Array {
                element_type,
                elements,
                ..
            } => {
                self.visit_type(program, element_type);
                for e in elements {
                    self.visit_pattern(program, e);
                }
            }
        }
    }

    fn visit_expr(&mut self, program: &VerificationProgram, expr: &VerificationExpression) {
        self.visit_type(program, &expr.type_);
        match &expr.kind {
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Variable(_)
            | VerificationExpressionKind::Unsupported { .. } => {}
            VerificationExpressionKind::Constant(cid) => self.visit_constant(program, *cid),
            VerificationExpressionKind::FunctionReference {
                function,
                type_arguments,
            } => {
                self.visit_function(program, *function);
                for t in type_arguments {
                    self.visit_type(program, t);
                }
            }
            VerificationExpressionKind::Let {
                pattern,
                value,
                body,
            } => {
                self.visit_pattern(program, pattern);
                self.visit_expr(program, value);
                self.visit_expr(program, body);
            }
            VerificationExpressionKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.visit_expr(program, condition);
                self.visit_expr(program, then_branch);
                self.visit_expr(program, else_branch);
            }
            VerificationExpressionKind::Match { scrutinee, arms } => {
                self.visit_expr(program, scrutinee);
                for arm in arms {
                    self.visit_pattern(program, &arm.pattern);
                    if let Some(g) = &arm.guard {
                        self.visit_expr(program, g);
                    }
                    self.visit_expr(program, &arm.body);
                }
            }
            VerificationExpressionKind::And { left, right }
            | VerificationExpressionKind::Or { left, right } => {
                self.visit_expr(program, left);
                self.visit_expr(program, right);
            }
            VerificationExpressionKind::Try { base, .. }
            | VerificationExpressionKind::Unary { operand: base, .. }
            | VerificationExpressionKind::Field { base, .. }
            | VerificationExpressionKind::TupleIndex { base, .. }
            | VerificationExpressionKind::Lambda { body: base, .. }
            | VerificationExpressionKind::Old(base) => {
                self.visit_expr(program, base);
            }
            VerificationExpressionKind::Index {
                base,
                index,
                element_type,
            } => {
                self.visit_type(program, element_type);
                self.visit_expr(program, base);
                self.visit_expr(program, index);
            }
            VerificationExpressionKind::Primitive { arguments, .. }
            | VerificationExpressionKind::Tuple(arguments) => {
                for a in arguments {
                    self.visit_expr(program, a);
                }
            }
            VerificationExpressionKind::Array {
                element_type,
                elements,
            } => {
                self.visit_type(program, element_type);
                for e in elements {
                    self.visit_expr(program, e);
                }
            }
            VerificationExpressionKind::Struct {
                constructor,
                type_arguments,
                fields,
            }
            | VerificationExpressionKind::Enum {
                constructor,
                type_arguments,
                fields,
                ..
            } => {
                self.visit_struct(program, *constructor);
                for t in type_arguments {
                    self.visit_type(program, t);
                }
                for f in fields {
                    self.visit_expr(program, f);
                }
            }
            VerificationExpressionKind::Call { callee, arguments } => {
                match callee {
                    VerificationCallee::Direct {
                        function,
                        type_arguments,
                    } => {
                        self.visit_function(program, *function);
                        for t in type_arguments {
                            self.visit_type(program, t);
                        }
                    }
                    VerificationCallee::Known {
                        function,
                        type_arguments,
                        ..
                    } => {
                        if let Some(fid) = function {
                            self.visit_function(program, *fid);
                        }
                        for t in type_arguments {
                            self.visit_type(program, t);
                        }
                    }
                    VerificationCallee::Trait {
                        receiver_type,
                        type_arguments,
                        ..
                    } => {
                        self.visit_type(program, receiver_type);
                        for t in type_arguments {
                            self.visit_type(program, t);
                        }
                        // Conservatively include all trait `impl` functions in the program
                        // so adding a new trait `impl` that creates a cycle invalidates cache.
                        let impl_fns: Vec<FnId> = program
                            .functions
                            .iter()
                            .filter(|(_, f)| f.is_trait_implementation)
                            .map(|(&fid, _)| fid)
                            .collect();
                        for impl_fid in impl_fns {
                            self.visit_function(program, impl_fid);
                        }
                    }
                    VerificationCallee::RefinementProject | VerificationCallee::Opaque { .. } => {}
                }
                for a in arguments {
                    self.visit_expr(program, a);
                }
            }
            VerificationExpressionKind::Forall {
                variable_type,
                condition,
                body,
                ..
            } => {
                self.visit_type(program, variable_type);
                match condition {
                    Some(c) => self.visit_expr(program, c),
                    None => {}
                }
                self.visit_expr(program, body);
            }
        }
    }

    fn finish(self, program: &VerificationProgram, root_kind: &str, root_id: u64) -> String {
        let mut h = Sha256::new();
        h.text(CACHE_SCHEMA_VERSION);
        h.text(env!("CARGO_PKG_VERSION"));
        h.text(root_kind);
        h.field(&root_id.to_le_bytes());

        // Hash every reachable function, constant, and struct in deterministic BTreeSet order.
        h.field(&(self.functions.len() as u64).to_le_bytes());
        for fid in &self.functions {
            h.field(&(fid.index() as u64).to_le_bytes());
            if let Some(f) = program.functions.get(fid) {
                hash_function(&mut h, f);
            }
        }

        h.field(&(self.constants.len() as u64).to_le_bytes());
        for cid in &self.constants {
            h.field(&(cid.index() as u64).to_le_bytes());
            match program.constants.get(cid) {
                Some(c) => hash_constant(&mut h, c),
                None => {}
            }
        }

        h.field(&(self.structs.len() as u64).to_le_bytes());
        for sid in &self.structs {
            h.field(&(sid.index() as u64).to_le_bytes());
            if let Some(s) = program.structs.get(sid) {
                hash_struct(&mut h, s);
            }
        }

        h.finish()
    }
}

fn hash_span(h: &mut Sha256, span: Span) {
    h.field(&span.file.0.to_le_bytes());
    h.field(&span.start.to_le_bytes());
    h.field(&span.end.to_le_bytes());
}

fn hash_function(h: &mut Sha256, f: &VerificationFunction) {
    h.text(&f.name);
    hash_span(h, f.span);
    h.field(&[
        u8::from(f.is_trait_implementation),
        u8::from(f.is_stdlib),
        u8::from(f.is_pure),
        u8::from(f.needs_verification),
    ]);
    h.field(&(f.parameters.len() as u64).to_le_bytes());
    for p in &f.parameters {
        h.field(&p.0.to_le_bytes());
    }
    if let Some(rv) = f.return_variable {
        h.field(&[1]);
        h.field(&rv.0.to_le_bytes());
    } else {
        h.field(&[0]);
    }
    hash_locals(h, &f.locals);
    hash_type(h, &f.return_type);
    hash_clauses(h, &f.requires);
    hash_clauses(h, &f.ensures);
    hash_clauses(h, &f.on_crash);
    if let Some(rec) = &f.recurses {
        h.field(&[1]);
        hash_recurse(h, rec);
    } else {
        h.field(&[0]);
    }
    if let Some(term) = &f.terminates {
        h.field(&[1]);
        hash_clause(h, term);
    } else {
        h.field(&[0]);
    }
    if let Some(body) = &f.body {
        h.field(&[1]);
        hash_expr(h, body);
    } else {
        h.field(&[0]);
    }
}

fn hash_constant(h: &mut Sha256, c: &VerificationConstant) {
    hash_span(h, c.span);
    h.field(&[u8::from(c.needs_verification)]);
    h.text(&c.name);
    hash_locals(h, &c.locals);
    hash_type(h, &c.type_);
    hash_expr(h, &c.body);
}

fn hash_struct(h: &mut Sha256, s: &VerificationStruct) {
    h.text(&s.name);
    h.field(&[u8::from(s.has_structural_equality), u8::from(s.is_flags)]);
    if let Some(sv) = s.self_variable {
        h.field(&[1]);
        h.field(&sv.0.to_le_bytes());
    } else {
        h.field(&[0]);
    }
    hash_locals(h, &s.locals);
    h.field(&(s.field_types.len() as u64).to_le_bytes());
    for ft in &s.field_types {
        hash_type(h, ft);
    }
    hash_clauses(h, &s.invariants);
    hash_clauses(h, &s.transitions);
}

fn hash_locals(h: &mut Sha256, locals: &[VerificationLocal]) {
    h.field(&(locals.len() as u64).to_le_bytes());
    for l in locals {
        h.field(&l.id.0.to_le_bytes());
        hash_span(h, l.span);
        h.text(&l.name);
        hash_type(h, &l.type_);
    }
}

fn hash_clauses(h: &mut Sha256, clauses: &[VerificationClause]) {
    h.field(&(clauses.len() as u64).to_le_bytes());
    for c in clauses {
        hash_clause(h, c);
    }
}

fn hash_clause(h: &mut Sha256, c: &VerificationClause) {
    hash_span(h, c.span);
    match &c.name {
        Some(name) => {
            h.field(&[1]);
            h.text(name);
        }
        None => {
            h.field(&[0]);
        }
    }
    hash_expr(h, &c.expression);
}

fn hash_recurse(h: &mut Sha256, r: &VerificationRecurseClause) {
    hash_span(h, r.span);
    match &r.name {
        Some(name) => {
            h.field(&[1]);
            h.text(name);
        }
        None => h.field(&[0]),
    }
    h.text(&format!("{:?}", r.direction));
    hash_expr(h, &r.expression);
}

fn hash_type(h: &mut Sha256, ty: &VerificationType) {
    h.text(&format!("{ty:?}"));
}

fn hash_literal(h: &mut Sha256, lit: &VerificationLiteral) {
    match lit {
        VerificationLiteral::Integer {
            magnitude,
            negative,
            width,
        } => {
            h.field(&[1, u8::from(*negative)]);
            h.field(&magnitude.to_le_bytes());
            h.text(&format!("{width:?}"));
        }
        VerificationLiteral::Float(f) => {
            h.field(&[2]);
            h.field(&f.to_bits().to_le_bytes());
        }
        VerificationLiteral::Character(c) => {
            h.field(&[3]);
            h.field(&(*c as u32).to_le_bytes());
        }
        VerificationLiteral::Boolean(b) => {
            h.field(&[4, u8::from(*b)]);
        }
        VerificationLiteral::String(s) => {
            h.field(&[5]);
            h.text(s);
        }
        VerificationLiteral::Unit => {
            h.field(&[6]);
        }
    }
}

fn hash_pattern(h: &mut Sha256, pat: &VerificationPattern) {
    hash_type(h, &pat.type_);
    match &pat.kind {
        VerificationPatternKind::Wildcard => h.field(&[1]),
        VerificationPatternKind::Bind {
            variable,
            subpattern,
        } => {
            h.field(&[2]);
            h.field(&variable.0.to_le_bytes());
            match subpattern {
                Some(sub) => {
                    h.field(&[1]);
                    hash_pattern(h, sub);
                }
                None => {
                    h.field(&[0]);
                }
            }
        }
        VerificationPatternKind::Literal(lit) => {
            h.field(&[3]);
            hash_literal(h, lit);
        }
        VerificationPatternKind::Tuple(subs) => {
            h.field(&[4]);
            h.field(&(subs.len() as u64).to_le_bytes());
            for s in subs {
                hash_pattern(h, s);
            }
        }
        VerificationPatternKind::Struct {
            constructor,
            fields,
        } => {
            h.field(&[5]);
            h.field(&(constructor.index() as u64).to_le_bytes());
            h.field(&(fields.len() as u64).to_le_bytes());
            for f in fields {
                h.field(&(f.field_index.index() as u64).to_le_bytes());
                hash_pattern(h, &f.pattern);
            }
        }
        VerificationPatternKind::Variant {
            constructor,
            variant_tag,
            fields,
        } => {
            h.field(&[6]);
            h.field(&(constructor.index() as u64).to_le_bytes());
            h.field(&(variant_tag.index() as u64).to_le_bytes());
            h.field(&(fields.len() as u64).to_le_bytes());
            for f in fields {
                h.field(&(f.field_index.index() as u64).to_le_bytes());
                hash_pattern(h, &f.pattern);
            }
        }
        VerificationPatternKind::Array {
            element_type,
            elements,
            rest,
        } => {
            h.field(&[7]);
            hash_type(h, element_type);
            h.text(&format!("{rest:?}"));
            h.field(&(elements.len() as u64).to_le_bytes());
            for e in elements {
                hash_pattern(h, e);
            }
        }
        VerificationPatternKind::Or(subs) => {
            h.field(&[8]);
            h.field(&(subs.len() as u64).to_le_bytes());
            for s in subs {
                hash_pattern(h, s);
            }
        }
        VerificationPatternKind::Unsupported { reason } => {
            h.field(&[9]);
            h.text(reason);
        }
    }
}

fn hash_expr(h: &mut Sha256, expr: &VerificationExpression) {
    hash_span(h, expr.span);
    hash_type(h, &expr.type_);
    match &expr.kind {
        VerificationExpressionKind::Literal(lit) => {
            h.field(&[1]);
            hash_literal(h, lit);
        }
        VerificationExpressionKind::Variable(v) => {
            h.field(&[2]);
            h.field(&v.0.to_le_bytes());
        }
        VerificationExpressionKind::Constant(c) => {
            h.field(&[3]);
            h.field(&(c.index() as u64).to_le_bytes());
        }
        VerificationExpressionKind::Let {
            pattern,
            value,
            body,
        } => {
            h.field(&[4]);
            hash_pattern(h, pattern);
            hash_expr(h, value);
            hash_expr(h, body);
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            h.field(&[5]);
            hash_expr(h, condition);
            hash_expr(h, then_branch);
            hash_expr(h, else_branch);
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            h.field(&[6]);
            hash_expr(h, scrutinee);
            h.field(&(arms.len() as u64).to_le_bytes());
            for arm in arms {
                hash_pattern(h, &arm.pattern);
                if let Some(g) = &arm.guard {
                    h.field(&[1]);
                    hash_expr(h, g);
                } else {
                    h.field(&[0]);
                }
                hash_expr(h, &arm.body);
            }
        }
        VerificationExpressionKind::And { left, right } => {
            h.field(&[7]);
            hash_expr(h, left);
            hash_expr(h, right);
        }
        VerificationExpressionKind::Or { left, right } => {
            h.field(&[8]);
            hash_expr(h, left);
            hash_expr(h, right);
        }
        VerificationExpressionKind::Try { base, kind } => {
            h.field(&[9]);
            h.text(&format!("{kind:?}"));
            hash_expr(h, base);
        }
        VerificationExpressionKind::Unary { operator, operand } => {
            h.field(&[10]);
            h.text(&format!("{operator:?}"));
            hash_expr(h, operand);
        }
        VerificationExpressionKind::Primitive {
            operator,
            primitive,
            arguments,
        } => {
            h.field(&[11]);
            h.text(&format!("{operator:?}:{primitive:?}"));
            h.field(&(arguments.len() as u64).to_le_bytes());
            for a in arguments {
                hash_expr(h, a);
            }
        }
        VerificationExpressionKind::Struct {
            constructor,
            type_arguments,
            fields,
        } => {
            h.field(&[12]);
            h.field(&(constructor.index() as u64).to_le_bytes());
            h.field(&(type_arguments.len() as u64).to_le_bytes());
            for t in type_arguments {
                hash_type(h, t);
            }
            h.field(&(fields.len() as u64).to_le_bytes());
            for f in fields {
                hash_expr(h, f);
            }
        }
        VerificationExpressionKind::Field { base, field_index } => {
            h.field(&[13]);
            h.field(&(field_index.index() as u64).to_le_bytes());
            hash_expr(h, base);
        }
        VerificationExpressionKind::Enum {
            constructor,
            type_arguments,
            variant_tag,
            fields,
        } => {
            h.field(&[14]);
            h.field(&(constructor.index() as u64).to_le_bytes());
            h.field(&(variant_tag.index() as u64).to_le_bytes());
            h.field(&(type_arguments.len() as u64).to_le_bytes());
            for t in type_arguments {
                hash_type(h, t);
            }
            h.field(&(fields.len() as u64).to_le_bytes());
            for f in fields {
                hash_expr(h, f);
            }
        }
        VerificationExpressionKind::Tuple(elems) => {
            h.field(&[15]);
            h.field(&(elems.len() as u64).to_le_bytes());
            for e in elems {
                hash_expr(h, e);
            }
        }
        VerificationExpressionKind::TupleIndex {
            base,
            element_index,
        } => {
            h.field(&[16]);
            h.field(&(*element_index as u64).to_le_bytes());
            hash_expr(h, base);
        }
        VerificationExpressionKind::Array {
            element_type,
            elements,
        } => {
            h.field(&[17]);
            hash_type(h, element_type);
            h.field(&(elements.len() as u64).to_le_bytes());
            for e in elements {
                hash_expr(h, e);
            }
        }
        VerificationExpressionKind::Index {
            base,
            index,
            element_type,
        } => {
            h.field(&[18]);
            hash_type(h, element_type);
            hash_expr(h, base);
            hash_expr(h, index);
        }
        VerificationExpressionKind::Call { callee, arguments } => {
            h.field(&[19]);
            match callee {
                VerificationCallee::Direct {
                    function,
                    type_arguments,
                } => {
                    h.field(&[1]);
                    h.field(&(function.index() as u64).to_le_bytes());
                    for t in type_arguments {
                        hash_type(h, t);
                    }
                }
                VerificationCallee::Known {
                    operation,
                    function,
                    type_arguments,
                } => {
                    h.field(&[2]);
                    h.text(&format!("{operation:?}"));
                    if let Some(fid) = function {
                        h.field(&(fid.index() as u64).to_le_bytes());
                    }
                    for t in type_arguments {
                        hash_type(h, t);
                    }
                }
                VerificationCallee::Trait {
                    trait_id,
                    method,
                    receiver_type,
                    type_arguments,
                    structural_equality,
                    reflexive_equality,
                } => {
                    h.field(&[
                        3,
                        u8::from(*structural_equality),
                        u8::from(*reflexive_equality),
                    ]);
                    h.field(&(trait_id.index() as u64).to_le_bytes());
                    h.field(&(method.index() as u64).to_le_bytes());
                    hash_type(h, receiver_type);
                    for t in type_arguments {
                        hash_type(h, t);
                    }
                }
                VerificationCallee::RefinementProject => h.field(&[4]),
                VerificationCallee::Opaque { reason } => {
                    h.field(&[5]);
                    h.text(reason);
                }
            }
            h.field(&(arguments.len() as u64).to_le_bytes());
            for a in arguments {
                hash_expr(h, a);
            }
        }
        VerificationExpressionKind::FunctionReference {
            function,
            type_arguments,
        } => {
            h.field(&[20]);
            h.field(&(function.index() as u64).to_le_bytes());
            for t in type_arguments {
                hash_type(h, t);
            }
        }
        VerificationExpressionKind::Lambda {
            parameters,
            captures,
            body,
        } => {
            h.field(&[21]);
            for p in parameters {
                h.field(&p.0.to_le_bytes());
            }
            for c in captures {
                h.field(&c.0.to_le_bytes());
            }
            hash_expr(h, body);
        }
        VerificationExpressionKind::Forall {
            variable,
            variable_type,
            condition,
            body,
        } => {
            h.field(&[22]);
            h.field(&variable.0.to_le_bytes());
            hash_type(h, variable_type);
            match condition {
                Some(c) => {
                    h.field(&[1]);
                    hash_expr(h, c);
                }
                None => {
                    h.field(&[0]);
                }
            }
            hash_expr(h, body);
        }
        VerificationExpressionKind::Old(inner) => {
            h.field(&[23]);
            hash_expr(h, inner);
        }
        VerificationExpressionKind::Unsupported { reason } => {
            h.field(&[24]);
            h.text(reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lower::lower_program;

    fn digest_of_fn(source: &str, name: &str) -> String {
        let checked = crate::lower::tests::check_source_for_tests(source);
        let program = lower_program(&checked);
        let (&fid, _) = program
            .functions
            .iter()
            .find(|(_, f)| f.name == name)
            .expect("function not found");
        function_digest(&program, fid)
    }

    #[test]
    fn closed_ir_digest_invalidates_on_callee_contract_or_struct_invariant_change() {
        let base = "struct Pos { n: Int, invariant (self.n > 0) }
            fn helper(x: Int): Int ensures (return >= x) { x }
            fn caller(x: Int): Pos requires (x > 0) { Pos { n: helper(x) } }";
        let changed_callee = "struct Pos { n: Int, invariant (self.n > 0) }
            fn helper(x: Int): Int ensures (return >= x + 1) { x }
            fn caller(x: Int): Pos requires (x > 0) { Pos { n: helper(x) } }";
        let changed_inv = "struct Pos { n: Int, invariant (self.n > 1) }
            fn helper(x: Int): Int ensures (return >= x) { x }
            fn caller(x: Int): Pos requires (x > 0) { Pos { n: helper(x) } }";

        let d_base = digest_of_fn(base, "caller");
        let d_same = digest_of_fn(base, "caller");
        let d_callee = digest_of_fn(changed_callee, "caller");
        let d_inv = digest_of_fn(changed_inv, "caller");

        assert_eq!(d_base, d_same);
        assert_ne!(
            d_base, d_callee,
            "callee ensures change must invalidate digest"
        );
        assert_ne!(
            d_base, d_inv,
            "struct invariant change must invalidate digest"
        );
    }

    #[test]
    fn cache_save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("buri-verify-cache-{}", std::process::id()));
        let path = dir.join("verify.cache");
        let mut cache = VerifyCache::new();
        let d = digest_of_fn("fn f(x: Int): Int { x }", "f");
        let rec = ObligationRecord {
            item: "f".to_string(),
            kind: "contract",
            label: "transition of `Count` in `step`".to_string(),
            engine: "builtin",
            status: ObligationStatus::Proved,
            executability: Executability::Executable,
            span: Span::new(FileId(1), 10, 42),
            counterexample: None,
            assumptions: vec!["requires:f".to_string()],
        };
        cache.insert(d.clone(), vec![rec.clone()]);
        cache.save(&path).expect("save cache");

        let loaded = VerifyCache::load(&path);
        assert!(loaded.contains(&d));
        let replayed = loaded.get(&d).expect("cached records");
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].label, rec.label);
        assert_eq!(replayed[0].span, rec.span);
        assert_eq!(replayed[0].assumptions, rec.assumptions);

        // Corrupt or truncated cache files fail closed to an empty cache.
        std::fs::write(&path, format!("{CACHE_SCHEMA_VERSION}\nD {d} 1\n")).expect("write");
        assert!(VerifyCache::load(&path).is_empty());
        std::fs::write(&path, format!("{CACHE_SCHEMA_VERSION}\nD {d} 1\nGARBAGE\n"))
            .expect("write");
        assert!(VerifyCache::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
