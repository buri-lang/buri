//! Production-fidelity Lean 4 model, audit, and manifest export directly from
//! [`VerificationProgram`].
//!
//! Soundness invariants:
//! - Consumes only [`VerificationProgram`] (never `TypedExpr`), guaranteeing
//!   identical lowering semantics with the built-in verifier.
//! - Eliminates runtime-vs-Lean arithmetic divergence by emitting explicit
//!   checked machine-integer overflow, underflow, division-by-zero, and
//!   `MIN / -1` safety theorems alongside recursive field/tuple/list range
//!   invariants.
//! - Exports all contract obligation kinds: `ensures`, arithmetic/division/list-bounds
//!   safety (including inside closures), struct invariants at every construction site,
//!   callee `requires` at call sites, struct transitions, termination measures,
//!   constants, and refinements.
//! - Emits types and functions in topological dependency order (including contract-free
//!   helpers and upstream dependencies), lowers guarded matches with sequential
//!   fallthrough, and emits a machine-readable `lean_manifest.json` + strict non-vacuous
//!   `Audit.lean`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use buri_diagnostics::diagnostics::{Diagnostic, Diagnostics, FileId, Span};
use buri_semantics::compiler::semantics::types::{ConstId, FnId, Prim, TyConId};

use crate::ir::{
    KnownOperation, ListOperation, MapOperation, OptionOperation, ResultOperation, SetOperation,
    StringOperation, VariableId, VerificationCallee, VerificationConstant, VerificationEnum,
    VerificationExpression, VerificationExpressionKind, VerificationFunction, VerificationLiteral,
    VerificationMatchArm, VerificationPattern, VerificationPatternKind,
    VerificationPrimitiveOperator, VerificationProgram, VerificationRefinement,
    VerificationRefinementObligationKind, VerificationStruct, VerificationType,
    VerificationUnaryOperator,
};

/// Schema version for `lean_manifest.json`.
pub const LEAN_MANIFEST_SCHEMA: &str = "buri-lean-manifest-v1";

/// One exported definition recorded in `lean_manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeanManifestDefinition {
    pub name: String,
    pub lean_name: String,
    pub kind: &'static str,
    pub file: u32,
    pub span_start: u32,
    pub span_end: u32,
    pub ir_digest: String,
}

/// One exported theorem recorded in `lean_manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeanManifestTheorem {
    pub name: String,
    pub obligation_kind: &'static str,
    pub source_item: String,
    pub span_start: u32,
    pub span_end: u32,
}

/// One omission or unsupported item recorded in `lean_manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeanManifestOmission {
    pub item: String,
    pub reason: String,
    pub span_start: u32,
    pub span_end: u32,
}

/// Machine-readable translation manifest emitted alongside every Lean 4 export.
#[derive(Clone, Debug, Default)]
pub struct LeanManifest {
    pub definitions: Vec<LeanManifestDefinition>,
    pub theorems: Vec<LeanManifestTheorem>,
    pub trusted_primitives: Vec<String>,
    pub assumptions: Vec<String>,
    pub omissions: Vec<LeanManifestOmission>,
}

impl LeanManifest {
    /// Serialize this manifest to deterministic JSON (`lean_manifest.json`).
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{{");
        let _ = writeln!(out, "  \"schema_version\": \"{LEAN_MANIFEST_SCHEMA}\",");
        let _ = writeln!(out, "  \"definitions\": [");
        for (i, d) in self.definitions.iter().enumerate() {
            let comma = match i.saturating_add(1) < self.definitions.len() {
                true => ",",
                false => "",
            };
            let _ = writeln!(
                out,
                "    {{\"name\": {}, \"lean_name\": {}, \"kind\": {}, \"file\": {}, \"span_start\": {}, \"span_end\": {}, \"ir_digest\": {}}}{comma}",
                json_str(&d.name),
                json_str(&d.lean_name),
                json_str(d.kind),
                d.file,
                d.span_start,
                d.span_end,
                json_str(&d.ir_digest),
            );
        }
        let _ = writeln!(out, "  ],");
        let _ = writeln!(out, "  \"theorems\": [");
        for (i, t) in self.theorems.iter().enumerate() {
            let comma = match i.saturating_add(1) < self.theorems.len() {
                true => ",",
                false => "",
            };
            let _ = writeln!(
                out,
                "    {{\"name\": {}, \"obligation_kind\": {}, \"source_item\": {}, \"span_start\": {}, \"span_end\": {}}}{comma}",
                json_str(&t.name),
                json_str(t.obligation_kind),
                json_str(&t.source_item),
                t.span_start,
                t.span_end,
            );
        }
        let _ = writeln!(out, "  ],");
        let _ = writeln!(out, "  \"trusted_primitives\": [");
        for (i, p) in self.trusted_primitives.iter().enumerate() {
            let comma = match i.saturating_add(1) < self.trusted_primitives.len() {
                true => ",",
                false => "",
            };
            let _ = writeln!(out, "    {}{comma}", json_str(p));
        }
        let _ = writeln!(out, "  ],");
        let _ = writeln!(out, "  \"assumptions\": [");
        for (i, a) in self.assumptions.iter().enumerate() {
            let comma = match i.saturating_add(1) < self.assumptions.len() {
                true => ",",
                false => "",
            };
            let _ = writeln!(out, "    {}{comma}", json_str(a));
        }
        let _ = writeln!(out, "  ],");
        let _ = writeln!(out, "  \"omissions\": [");
        for (i, o) in self.omissions.iter().enumerate() {
            let comma = match i.saturating_add(1) < self.omissions.len() {
                true => ",",
                false => "",
            };
            let _ = writeln!(
                out,
                "    {{\"item\": {}, \"reason\": {}, \"span_start\": {}, \"span_end\": {}}}{comma}",
                json_str(&o.item),
                json_str(&o.reason),
                o.span_start,
                o.span_end,
            );
        }
        let _ = writeln!(out, "  ]");
        let _ = write!(out, "}}");
        out
    }
}

/// Result of exporting a [`VerificationProgram`] to Lean 4 source files.
#[derive(Clone, Debug)]
pub struct LeanExport {
    pub model_lean: String,
    pub audit_lean: String,
    pub manifest_json: String,
    pub manifest: LeanManifest,
    pub theorems: Vec<String>,
}

/// Collision-free qualified name table for structs, enums, constants, and functions.
struct NameTable {
    structs: HashMap<TyConId, String>,
    enums: HashMap<TyConId, String>,
    constants: HashMap<ConstId, String>,
    functions: HashMap<FnId, String>,
}

impl NameTable {
    fn build(program: &VerificationProgram) -> Self {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for s in program.structs.values() {
            *counts.entry(sanitize_raw(&s.name)).or_insert(0) += 1;
        }
        for e in program.enums.values() {
            *counts.entry(sanitize_raw(&e.name)).or_insert(0) += 1;
        }
        for c in program.constants.values() {
            *counts.entry(sanitize_raw(&c.name)).or_insert(0) += 1;
        }
        for f in program.functions.values() {
            *counts.entry(sanitize_raw(&f.name)).or_insert(0) += 1;
        }

        let mut structs = HashMap::new();
        for (id, s) in &program.structs {
            let raw = sanitize_raw(&s.name);
            let name = match counts.get(&raw).copied().unwrap_or(0) > 1 {
                true => format!("buri_m{}_s{}_{raw}", s.module.index(), id.index()),
                false => format!("buri_{raw}"),
            };
            structs.insert(*id, name);
        }
        let mut enums = HashMap::new();
        for (id, e) in &program.enums {
            let raw = sanitize_raw(&e.name);
            let name = match counts.get(&raw).copied().unwrap_or(0) > 1 {
                true => format!("buri_m{}_e{}_{raw}", e.module.index(), id.index()),
                false => format!("buri_{raw}"),
            };
            enums.insert(*id, name);
        }
        let mut constants = HashMap::new();
        for (id, c) in &program.constants {
            let raw = sanitize_raw(&c.name);
            let name = match counts.get(&raw).copied().unwrap_or(0) > 1 {
                true => format!("buri_m{}_c{}_{raw}", c.module.index(), id.index()),
                false => format!("buri_{raw}"),
            };
            constants.insert(*id, name);
        }
        let mut functions = HashMap::new();
        for (id, f) in &program.functions {
            let raw = sanitize_raw(&f.name);
            let name = match counts.get(&raw).copied().unwrap_or(0) > 1 {
                true => format!("buri_m{}_f{}_{raw}", f.module.index(), id.index()),
                false => format!("buri_{raw}"),
            };
            functions.insert(*id, name);
        }
        Self {
            structs,
            enums,
            constants,
            functions,
        }
    }
}

struct ExportCtx<'a> {
    program: &'a VerificationProgram,
    names: NameTable,
    unfold_defs: Vec<String>,
    theorems: Vec<String>,
    manifest: LeanManifest,
    exported_types: HashMap<TyConId, bool>,
    refinement_proj: Option<String>,
}

/// One collected body safety/contract obligation to emit as a Lean theorem.
struct BodyObligation {
    suffix: &'static str,
    kind: &'static str,
    extra_binders: Vec<(String, String)>,
    path_hyps: Vec<String>,
    goal: String,
    span: Span,
}

const LEAN_PRELUDE: &str = r#"-- Embedded verified prelude for Buri Lean 4 models (schema v1).
structure BuriFloat where
  bits : UInt64
  deriving DecidableEq, Repr, Inhabited

def buri_float_is_nan (x : BuriFloat) : Bool :=
  ((x.bits &&& 0x7ff0000000000000) == 0x7ff0000000000000) && ((x.bits &&& 0x000fffffffffffff) != 0)

def buri_float_is_zero (x : BuriFloat) : Bool :=
  (x.bits &&& 0x7fffffffffffffff) == 0

def buri_float_eq (a b : BuriFloat) : Bool :=
  (a.bits == b.bits) || (buri_float_is_zero a && buri_float_is_zero b) || (buri_float_is_nan a && buri_float_is_nan b)

@[simp, grind =] theorem buri_float_eq_refl (a : BuriFloat) : buri_float_eq a a = true := by
  simp [buri_float_eq]

class BuriEq (α : Type) where
  beq : α → α → Bool
  beq_refl : ∀ x : α, beq x x = true

@[simp, grind =] theorem BuriEq.refl {α : Type} [BuriEq α] (x : α) : BuriEq.beq x x = true :=
  BuriEq.beq_refl x

instance : BuriEq BuriFloat where
  beq := buri_float_eq
  beq_refl := buri_float_eq_refl

instance : BuriEq Int where
  beq := (· == ·)
  beq_refl := by intro x; simp

instance : BuriEq Bool where
  beq := (· == ·)
  beq_refl := by intro x; simp

instance : BuriEq String where
  beq := (· == ·)
  beq_refl := by intro x; simp

instance : BuriEq Char where
  beq := (· == ·)
  beq_refl := by intro x; simp

instance : BuriEq Unit where
  beq _ _ := true
  beq_refl := by intro _; rfl

def buri_list_eq {α : Type} [BuriEq α] : List α → List α → Bool
  | [], [] => true
  | x :: xs, y :: ys => BuriEq.beq x y && buri_list_eq xs ys
  | _, _ => false

theorem buri_list_eq_refl {α : Type} [BuriEq α] (xs : List α) : buri_list_eq xs xs = true := by
  induction xs with
  | nil => rfl
  | cons x xs ih => simp [buri_list_eq, ih]

instance {α : Type} [BuriEq α] : BuriEq (List α) where
  beq := buri_list_eq
  beq_refl := buri_list_eq_refl

instance {α : Type} [BuriEq α] : BuriEq (Option α) where
  beq a b := match a, b with
    | none, none => true
    | some x, some y => BuriEq.beq x y
    | _, _ => false
  beq_refl := by intro x; cases x <;> simp

instance {α β : Type} [BuriEq α] [BuriEq β] : BuriEq (α × β) where
  beq a b := BuriEq.beq a.1 b.1 && BuriEq.beq a.2 b.2
  beq_refl := by intro x; simp

def buri_prelude_list_slice {A : Type} (xs : List A) (lo hi : Int) : List A :=
  (xs.drop lo.toNat).take (hi - lo).toNat

def buri_prelude_fold {A B : Type} (xs : List A) (step : B → A → B) (init : B) : B :=
  xs.foldl step init

def buri_prelude_filter {A : Type} (xs : List A) (keep : A → Bool) : List A :=
  xs.filter keep

def buri_prelude_map {A B : Type} (xs : List A) (f : A → B) : List B :=
  xs.map f

def buri_prelude_map_empty {K V : Type} : List (K × V) := []

def buri_prelude_map_get {K V : Type} [BEq K] (m : List (K × V)) (k : K) : Option V :=
  (m.find? (fun p => p.1 == k)).map Prod.snd

def buri_prelude_map_has {K V : Type} [BEq K] (m : List (K × V)) (k : K) : Bool :=
  m.any (fun p => p.1 == k)

def buri_prelude_map_insert {K V : Type} [BEq K] (m : List (K × V)) (k : K) (v : V) : List (K × V) :=
  (k, v) :: m.filter (fun p => !(p.1 == k))

def buri_prelude_map_remove {K V : Type} [BEq K] (m : List (K × V)) (k : K) : List (K × V) :=
  m.filter (fun p => !(p.1 == k))

def buri_prelude_map_len {K V : Type} (m : List (K × V)) : Int :=
  (m.length : Int)

def buri_prelude_set_empty {A : Type} : List A := []

def buri_prelude_set_has {A : Type} [BEq A] (s : List A) (x : A) : Bool :=
  s.any (fun y => y == x)

def buri_prelude_set_insert {A : Type} [BEq A] (s : List A) (x : A) : List A :=
  if s.any (fun y => y == x) then s else x :: s

def buri_prelude_set_remove {A : Type} [BEq A] (s : List A) (x : A) : List A :=
  s.filter (fun y => !(y == x))

def buri_prelude_set_union {A : Type} [BEq A] (a b : List A) : List A :=
  b.foldl buri_prelude_set_insert a

def buri_prelude_set_intersect {A : Type} [BEq A] (a b : List A) : List A :=
  a.filter (fun x => buri_prelude_set_has b x)

def buri_prelude_set_diff {A : Type} [BEq A] (a b : List A) : List A :=
  a.filter (fun x => !(buri_prelude_set_has b x))

def buri_prelude_set_len {A : Type} (s : List A) : Int :=
  (s.length : Int)
"#;

/// Export all functions, constants, structs, enums, and refinements in `program`
/// belonging to `files` (or all if `files` is `None`), together with all reachable
/// helper/upstream definitions in topological order.
pub fn export_program(
    program: &VerificationProgram,
    files: Option<&[FileId]>,
    diagnostics: &mut Diagnostics,
) -> LeanExport {
    let mut model = String::new();
    let _ = writeln!(
        model,
        "-- Generated by buri verify --lean from VerificationProgram"
    );
    let _ = writeln!(model, "set_option linter.unusedVariables false");
    let _ = writeln!(model, "set_option linter.unusedSimpArgs false");
    let _ = writeln!(model, "namespace BuriModel\n");
    let _ = writeln!(model, "{LEAN_PRELUDE}");

    let mut ctx = ExportCtx {
        program,
        names: NameTable::build(program),
        unfold_defs: Vec::new(),
        theorems: Vec::new(),
        manifest: LeanManifest {
            definitions: Vec::new(),
            theorems: Vec::new(),
            trusted_primitives: vec![
                "BuriFloat".to_string(),
                "Int.tdiv".to_string(),
                "Int.tmod".to_string(),
                "buri_prelude_fold".to_string(),
                "buri_prelude_filter".to_string(),
                "buri_prelude_map".to_string(),
                "buri_prelude_map_get".to_string(),
                "buri_prelude_map_insert".to_string(),
                "buri_prelude_map_remove".to_string(),
                "buri_prelude_set_has".to_string(),
                "buri_prelude_set_insert".to_string(),
                "buri_prelude_set_remove".to_string(),
            ],
            assumptions: vec![
                "parameter_integer_width_bounds".to_string(),
                "parameter_struct_invariants".to_string(),
            ],
            omissions: Vec::new(),
        },
        exported_types: HashMap::new(),
        refinement_proj: None,
    };

    // 1. Collect all target items in `files` plus their transitive helper/constant
    //    dependencies so upstream/contract-free helpers are always defined before use.
    let (ordered_consts, target_consts, ordered_fns, target_fns) =
        collect_ordered_items(program, files);

    // 2. Emit structs and enums in topological type-dependency order so enum
    //    variants referencing structs and structs referencing enums never
    //    produce forward-reference errors in Lean 4. Only emit types that are
    //    in `files` or transitively referenced by exported items.
    let needed_types = collect_needed_types(program, files, &ordered_consts, &ordered_fns);
    let ordered_types = topo_sort_types(program, &needed_types);
    for tycon_id in ordered_types {
        match (program.structs.get(&tycon_id), program.enums.get(&tycon_id)) {
            (Some(s), _) => emit_struct(&mut model, s, &mut ctx, diagnostics),
            (None, Some(e)) => emit_enum(&mut model, e, &mut ctx),
            (None, None) => {}
        }
    }

    for cid in ordered_consts {
        match program.constants.get(&cid) {
            Some(c) => {
                let emit_theorems = target_consts.contains(&cid);
                emit_constant(&mut model, c, emit_theorems, &mut ctx, diagnostics);
            }
            None => {}
        }
    }

    for fid in ordered_fns {
        match program.functions.get(&fid) {
            Some(func) => {
                let is_target = target_fns.contains(&fid);
                match (is_target, func.on_crash.first()) {
                    (true, Some(oc)) => {
                        let reason = "`onCrash` contracts are not supported in Lean 4 export";
                        ctx.manifest.omissions.push(LeanManifestOmission {
                            item: func.name.clone(),
                            reason: reason.to_string(),
                            span_start: oc.span.start,
                            span_end: oc.span.end,
                        });
                        diagnostics.push(
                            Diagnostic::error(
                                oc.span,
                                format!(
                                    "`onCrash` contracts on `{}` are not supported in Lean 4 export",
                                    func.name
                                ),
                            )
                            .with_code("verification-failed"),
                        );
                        continue;
                    }
                    _ => {}
                }
                emit_function_and_theorems(&mut model, func, is_target, &mut ctx, diagnostics);
            }
            None => {}
        }
    }

    // 3. Export refinement declarations and their obligations.
    for refinement in &program.refinements {
        match matches_files(files, refinement.span.file) {
            true => emit_refinement(&mut model, refinement, &mut ctx, diagnostics),
            false => {}
        }
    }

    let _ = writeln!(model, "end BuriModel");

    let audit = build_audit_lean(&ctx.theorems);
    let manifest_json = ctx.manifest.to_json();
    LeanExport {
        model_lean: model,
        audit_lean: audit,
        manifest_json,
        manifest: ctx.manifest,
        theorems: ctx.theorems,
    }
}

fn collect_needed_types(
    program: &VerificationProgram,
    files: Option<&[FileId]>,
    ordered_consts: &[ConstId],
    ordered_fns: &[FnId],
) -> HashSet<TyConId> {
    let mut needed = HashSet::new();
    let mut work = Vec::new();
    for (id, s) in &program.structs {
        match (
            !s.invariants.is_empty() || !s.transitions.is_empty(),
            matches_files(files, s.span.file),
        ) {
            (true, true) => match needed.insert(*id) {
                true => work.push(*id),
                false => {}
            },
            _ => {}
        }
    }
    for &cid in ordered_consts {
        match program.constants.get(&cid) {
            Some(c) => {
                collect_type_deps(&c.type_, &mut work);
                for l in &c.locals {
                    collect_type_deps(&l.type_, &mut work);
                }
            }
            None => {}
        }
    }
    for &fid in ordered_fns {
        match program.functions.get(&fid) {
            Some(f) => {
                collect_type_deps(&f.return_type, &mut work);
                for l in &f.locals {
                    collect_type_deps(&l.type_, &mut work);
                }
            }
            None => {}
        }
    }
    for r in &program.refinements {
        match matches_files(files, r.span.file) {
            true => {
                match &r.project {
                    Some(p) => {
                        collect_type_deps(&p.concrete_type, &mut work);
                        collect_type_deps(&p.abstract_type, &mut work);
                        for l in &p.locals {
                            collect_type_deps(&l.type_, &mut work);
                        }
                    }
                    None => {}
                }
                for ob in &r.obligations {
                    for l in &ob.locals {
                        collect_type_deps(&l.type_, &mut work);
                    }
                }
            }
            false => {}
        }
    }
    while let Some(id) = work.pop() {
        needed.insert(id);
        let mut deps = Vec::new();
        match program.structs.get(&id) {
            Some(s) => {
                for fty in &s.field_types {
                    collect_type_deps(fty, &mut deps);
                }
            }
            None => {}
        }
        match program.enums.get(&id) {
            Some(e) => {
                for v in &e.variants {
                    for fty in &v.field_types {
                        collect_type_deps(fty, &mut deps);
                    }
                }
            }
            None => {}
        }
        for dep in deps {
            match needed.insert(dep) {
                true => work.push(dep),
                false => {}
            }
        }
    }
    needed
}

fn topo_sort_types(program: &VerificationProgram, needed: &HashSet<TyConId>) -> Vec<TyConId> {
    let mut visited = HashSet::new();
    let mut visiting = HashSet::new();
    let mut order = Vec::new();
    let mut all_ids: Vec<TyConId> = needed.iter().copied().collect();
    all_ids.sort();
    for id in all_ids {
        dfs_type(id, program, &mut visited, &mut visiting, &mut order);
    }
    order
}

fn dfs_type(
    id: TyConId,
    program: &VerificationProgram,
    visited: &mut HashSet<TyConId>,
    visiting: &mut HashSet<TyConId>,
    order: &mut Vec<TyConId>,
) {
    match (visited.contains(&id), visiting.contains(&id)) {
        (true, _) | (_, true) => return,
        (false, false) => {}
    }
    visiting.insert(id);
    let mut deps = Vec::new();
    match program.structs.get(&id) {
        Some(s) => {
            for fty in &s.field_types {
                collect_type_deps(fty, &mut deps);
            }
        }
        None => {}
    }
    match program.enums.get(&id) {
        Some(e) => {
            for v in &e.variants {
                for fty in &v.field_types {
                    collect_type_deps(fty, &mut deps);
                }
            }
        }
        None => {}
    }
    for dep in deps {
        dfs_type(dep, program, visited, visiting, order);
    }
    visiting.remove(&id);
    visited.insert(id);
    order.push(id);
}

fn collect_type_deps(ty: &VerificationType, out: &mut Vec<TyConId>) {
    match ty {
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => {
            out.push(*constructor);
            for a in type_arguments {
                collect_type_deps(a, out);
            }
        }
        VerificationType::Array(inner) => collect_type_deps(inner, out),
        VerificationType::Tuple(elems) => {
            for e in elems {
                collect_type_deps(e, out);
            }
        }
        VerificationType::Function {
            parameters,
            return_type,
        } => {
            for p in parameters {
                collect_type_deps(p, out);
            }
            collect_type_deps(return_type, out);
        }
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Context { .. }
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => {}
    }
}

fn collect_ordered_items(
    program: &VerificationProgram,
    files: Option<&[FileId]>,
) -> (Vec<ConstId>, HashSet<ConstId>, Vec<FnId>, HashSet<FnId>) {
    let mut target_consts = HashSet::new();
    let mut target_fns = HashSet::new();
    for (cid, c) in &program.constants {
        match (c.needs_verification, matches_files(files, c.span.file)) {
            (true, true) => {
                target_consts.insert(*cid);
            }
            _ => {}
        }
    }
    for (fid, f) in &program.functions {
        match (f.needs_verification, matches_files(files, f.span.file)) {
            (true, true) => {
                target_fns.insert(*fid);
            }
            _ => {}
        }
    }

    let mut needed_consts: HashSet<ConstId> = target_consts.clone();
    let mut needed_fns: HashSet<FnId> = target_fns.clone();
    let mut work_fns: Vec<FnId> = target_fns.iter().copied().collect();
    let mut work_consts: Vec<ConstId> = target_consts.iter().copied().collect();

    for r in &program.refinements {
        match matches_files(files, r.span.file) {
            true => {
                match &r.project {
                    Some(p) => collect_expr_refs(
                        &p.body,
                        &mut work_fns,
                        &mut work_consts,
                        &mut needed_fns,
                        &mut needed_consts,
                    ),
                    None => {}
                }
                for ob in &r.obligations {
                    for req in &ob.requires {
                        collect_expr_refs(
                            &req.expression,
                            &mut work_fns,
                            &mut work_consts,
                            &mut needed_fns,
                            &mut needed_consts,
                        );
                    }
                    match &ob.kind {
                        VerificationRefinementObligationKind::InitMapsTo {
                            concrete,
                            abstract_,
                        }
                        | VerificationRefinementObligationKind::StepMapsTo {
                            concrete,
                            abstract_,
                        } => {
                            collect_expr_refs(
                                concrete,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            );
                            collect_expr_refs(
                                abstract_,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            );
                        }
                        VerificationRefinementObligationKind::InitEnsures { predicate }
                        | VerificationRefinementObligationKind::StepEnsures { predicate } => {
                            collect_expr_refs(
                                predicate,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            );
                        }
                        VerificationRefinementObligationKind::Internal { concrete, .. } => {
                            collect_expr_refs(
                                concrete,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            );
                        }
                    }
                }
            }
            false => {}
        }
    }

    loop {
        match (work_fns.pop(), work_consts.pop()) {
            (Some(fid), maybe_cid) => {
                match maybe_cid {
                    Some(cid) => work_consts.push(cid),
                    None => {}
                }
                match program.functions.get(&fid) {
                    Some(f) => {
                        match &f.body {
                            Some(b) => collect_expr_refs(
                                b,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            ),
                            None => {}
                        }
                        for req in &f.requires {
                            collect_expr_refs(
                                &req.expression,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            );
                        }
                        for ens in &f.ensures {
                            collect_expr_refs(
                                &ens.expression,
                                &mut work_fns,
                                &mut work_consts,
                                &mut needed_fns,
                                &mut needed_consts,
                            );
                        }
                    }
                    None => {}
                }
            }
            (None, Some(cid)) => match program.constants.get(&cid) {
                Some(c) => {
                    collect_expr_refs(
                        &c.body,
                        &mut work_fns,
                        &mut work_consts,
                        &mut needed_fns,
                        &mut needed_consts,
                    );
                }
                None => {}
            },
            (None, None) => break,
        }
    }

    // Topological sort of needed constants and needed functions.
    let mut const_order = Vec::new();
    let mut c_vis = HashSet::new();
    let mut c_ing = HashSet::new();
    let mut c_sorted: Vec<ConstId> = needed_consts.iter().copied().collect();
    c_sorted.sort();
    for cid in c_sorted {
        dfs_const(
            cid,
            program,
            &needed_consts,
            &mut c_vis,
            &mut c_ing,
            &mut const_order,
        );
    }

    let mut fn_order = Vec::new();
    let mut f_vis = HashSet::new();
    let mut f_ing = HashSet::new();
    let mut f_sorted: Vec<FnId> = needed_fns.iter().copied().collect();
    f_sorted.sort();
    for fid in f_sorted {
        dfs_fn(
            fid,
            program,
            &needed_fns,
            &mut f_vis,
            &mut f_ing,
            &mut fn_order,
        );
    }

    (const_order, target_consts, fn_order, target_fns)
}

fn collect_expr_refs(
    expr: &VerificationExpression,
    work_fns: &mut Vec<FnId>,
    work_consts: &mut Vec<ConstId>,
    needed_fns: &mut HashSet<FnId>,
    needed_consts: &mut HashSet<ConstId>,
) {
    match &expr.kind {
        VerificationExpressionKind::Constant(cid) => match needed_consts.insert(*cid) {
            true => work_consts.push(*cid),
            false => {}
        },
        VerificationExpressionKind::FunctionReference { function, .. } => {
            match needed_fns.insert(*function) {
                true => work_fns.push(*function),
                false => {}
            }
        }
        VerificationExpressionKind::Call { callee, arguments } => {
            match callee {
                VerificationCallee::Direct { function, .. } => match needed_fns.insert(*function) {
                    true => work_fns.push(*function),
                    false => {}
                },
                VerificationCallee::Known { .. }
                | VerificationCallee::Trait { .. }
                | VerificationCallee::RefinementProject
                | VerificationCallee::Opaque { .. } => {}
            }
            for a in arguments {
                collect_expr_refs(a, work_fns, work_consts, needed_fns, needed_consts);
            }
        }
        VerificationExpressionKind::Let { value, body, .. } => {
            collect_expr_refs(value, work_fns, work_consts, needed_fns, needed_consts);
            collect_expr_refs(body, work_fns, work_consts, needed_fns, needed_consts);
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_expr_refs(condition, work_fns, work_consts, needed_fns, needed_consts);
            collect_expr_refs(
                then_branch,
                work_fns,
                work_consts,
                needed_fns,
                needed_consts,
            );
            collect_expr_refs(
                else_branch,
                work_fns,
                work_consts,
                needed_fns,
                needed_consts,
            );
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            collect_expr_refs(scrutinee, work_fns, work_consts, needed_fns, needed_consts);
            for arm in arms {
                match &arm.guard {
                    Some(g) => {
                        collect_expr_refs(g, work_fns, work_consts, needed_fns, needed_consts)
                    }
                    None => {}
                }
                collect_expr_refs(&arm.body, work_fns, work_consts, needed_fns, needed_consts);
            }
        }
        VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => {
            collect_expr_refs(left, work_fns, work_consts, needed_fns, needed_consts);
            collect_expr_refs(right, work_fns, work_consts, needed_fns, needed_consts);
        }
        VerificationExpressionKind::Unary { operand, .. }
        | VerificationExpressionKind::Field { base: operand, .. }
        | VerificationExpressionKind::TupleIndex { base: operand, .. }
        | VerificationExpressionKind::Old(operand)
        | VerificationExpressionKind::Try { base: operand, .. }
        | VerificationExpressionKind::Lambda { body: operand, .. } => {
            collect_expr_refs(operand, work_fns, work_consts, needed_fns, needed_consts);
        }
        VerificationExpressionKind::Primitive { arguments, .. }
        | VerificationExpressionKind::Struct {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Enum {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Tuple(arguments)
        | VerificationExpressionKind::Array {
            elements: arguments,
            ..
        } => {
            for a in arguments {
                collect_expr_refs(a, work_fns, work_consts, needed_fns, needed_consts);
            }
        }
        VerificationExpressionKind::Index { base, index, .. } => {
            collect_expr_refs(base, work_fns, work_consts, needed_fns, needed_consts);
            collect_expr_refs(index, work_fns, work_consts, needed_fns, needed_consts);
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => {
            match condition {
                Some(c) => collect_expr_refs(c, work_fns, work_consts, needed_fns, needed_consts),
                None => {}
            }
            collect_expr_refs(body, work_fns, work_consts, needed_fns, needed_consts);
        }
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Unsupported { .. } => {}
    }
}

fn dfs_const(
    id: ConstId,
    program: &VerificationProgram,
    needed: &HashSet<ConstId>,
    visited: &mut HashSet<ConstId>,
    visiting: &mut HashSet<ConstId>,
    order: &mut Vec<ConstId>,
) {
    match (visited.contains(&id), visiting.contains(&id)) {
        (true, _) | (_, true) => return,
        (false, false) => {}
    }
    visiting.insert(id);
    match program.constants.get(&id) {
        Some(c) => {
            let mut dep_fns = Vec::new();
            let mut dep_consts = Vec::new();
            let mut seen_f = HashSet::new();
            let mut seen_c = HashSet::new();
            collect_expr_refs(
                &c.body,
                &mut dep_fns,
                &mut dep_consts,
                &mut seen_f,
                &mut seen_c,
            );
            for dep in dep_consts {
                match needed.contains(&dep) {
                    true => dfs_const(dep, program, needed, visited, visiting, order),
                    false => {}
                }
            }
        }
        None => {}
    }
    visiting.remove(&id);
    visited.insert(id);
    order.push(id);
}

fn dfs_fn(
    id: FnId,
    program: &VerificationProgram,
    needed: &HashSet<FnId>,
    visited: &mut HashSet<FnId>,
    visiting: &mut HashSet<FnId>,
    order: &mut Vec<FnId>,
) {
    match (visited.contains(&id), visiting.contains(&id)) {
        (true, _) | (_, true) => return,
        (false, false) => {}
    }
    visiting.insert(id);
    match program.functions.get(&id) {
        Some(f) => {
            let mut dep_fns = Vec::new();
            let mut dep_consts = Vec::new();
            let mut seen_f = HashSet::new();
            let mut seen_c = HashSet::new();
            match &f.body {
                Some(b) => {
                    collect_expr_refs(b, &mut dep_fns, &mut dep_consts, &mut seen_f, &mut seen_c)
                }
                None => {}
            }
            for dep in dep_fns {
                match (dep != id, needed.contains(&dep)) {
                    (true, true) => dfs_fn(dep, program, needed, visited, visiting, order),
                    _ => {}
                }
            }
        }
        None => {}
    }
    visiting.remove(&id);
    visited.insert(id);
    order.push(id);
}

fn expr_calls_fn(expr: &VerificationExpression, target: FnId) -> bool {
    let mut fns = Vec::new();
    let mut consts = Vec::new();
    let mut sf = HashSet::new();
    let mut sc = HashSet::new();
    collect_expr_refs(expr, &mut fns, &mut consts, &mut sf, &mut sc);
    sf.contains(&target)
}

fn matches_files(files: Option<&[FileId]>, file: FileId) -> bool {
    match files {
        Some(fs) => fs.contains(&file),
        None => true,
    }
}

fn sanitize_raw(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().saturating_add(2));
    for ch in raw.chars() {
        match ch.is_ascii_alphanumeric() {
            true => out.push(ch),
            false => out.push('_'),
        }
    }
    match out.as_bytes().first().map(u8::is_ascii_digit) {
        None | Some(true) => out.insert(0, 'v'),
        Some(false) => {}
    }
    out
}

fn sanitize_ident(raw: &str) -> String {
    format!("buri_{}", sanitize_raw(raw))
}

fn is_builtin_option(e: &VerificationEnum) -> bool {
    match (e.name.as_str(), e.variants.as_slice()) {
        ("Option", [v0, v1]) => match (v0.name.as_str(), v1.name.as_str()) {
            ("Some", "None") => true,
            _ => false,
        },
        _ => false,
    }
}

fn is_builtin_map_name(name: &str) -> bool {
    matches!(name, "Map" | "OrderedMap")
}

fn is_builtin_set_name(name: &str) -> bool {
    matches!(name, "Set" | "IndexSet")
}

fn is_builtin_collection_name(name: &str) -> bool {
    matches!(name, "Map" | "OrderedMap" | "Set" | "IndexSet")
}

fn type_supports_decidable_eq(ty: &VerificationType, ctx: &ExportCtx<'_>) -> bool {
    type_supports_decidable_eq_inner(ty, ctx, &mut HashSet::new())
}

fn type_supports_decidable_eq_inner(
    ty: &VerificationType,
    ctx: &ExportCtx<'_>,
    visiting: &mut HashSet<TyConId>,
) -> bool {
    match ty {
        VerificationType::Primitive(p) => *p != Prim::U128,
        VerificationType::Unit | VerificationType::Context { .. } => true,
        VerificationType::Tuple(elems) => elems
            .iter()
            .all(|e| type_supports_decidable_eq_inner(e, ctx, visiting)),
        VerificationType::Array(inner) => type_supports_decidable_eq_inner(inner, ctx, visiting),
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => {
            match type_arguments
                .iter()
                .all(|a| type_supports_decidable_eq_inner(a, ctx, visiting))
            {
                false => return false,
                true => {}
            }
            match (
                ctx.program.structs.get(constructor),
                ctx.program.enums.get(constructor),
            ) {
                (Some(s), _) => match (is_builtin_collection_name(&s.name), s.type_params == 0) {
                    (true, _) => true,
                    (false, false) => false,
                    (false, true) => match visiting.insert(*constructor) {
                        false => true,
                        true => {
                            let ok = s
                                .field_types
                                .iter()
                                .all(|f| type_supports_decidable_eq_inner(f, ctx, visiting));
                            visiting.remove(constructor);
                            ok
                        }
                    },
                },
                (None, Some(e)) => match (is_builtin_option(e), e.type_params == 0) {
                    (true, _) => true,
                    (false, false) => false,
                    (false, true) => match visiting.insert(*constructor) {
                        false => true,
                        true => {
                            let ok = e.variants.iter().all(|v| {
                                v.field_types
                                    .iter()
                                    .all(|f| type_supports_decidable_eq_inner(f, ctx, visiting))
                            });
                            visiting.remove(constructor);
                            ok
                        }
                    },
                },
                (None, None) => false,
            }
        }
        VerificationType::Parameter(_)
        | VerificationType::Function { .. }
        | VerificationType::SelfType
        | VerificationType::Unknown => false,
    }
}

fn type_supports_inhabited(ty: &VerificationType, ctx: &ExportCtx<'_>) -> bool {
    type_supports_inhabited_inner(ty, ctx, &mut HashSet::new())
}

fn type_supports_inhabited_inner(
    ty: &VerificationType,
    ctx: &ExportCtx<'_>,
    visiting: &mut HashSet<TyConId>,
) -> bool {
    match ty {
        VerificationType::Primitive(p) => *p != Prim::U128,
        VerificationType::Unit | VerificationType::Context { .. } => true,
        VerificationType::Tuple(elems) => elems
            .iter()
            .all(|e| type_supports_inhabited_inner(e, ctx, visiting)),
        VerificationType::Array(_) => true,
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => match (
            ctx.program.structs.get(constructor),
            ctx.program.enums.get(constructor),
        ) {
            (Some(s), _) => match (is_builtin_collection_name(&s.name), s.type_params == 0) {
                (true, _) => true,
                (false, false) => false,
                (false, true) => match visiting.insert(*constructor) {
                    false => false,
                    true => {
                        let ok = s
                            .field_types
                            .iter()
                            .all(|f| type_supports_inhabited_inner(f, ctx, visiting));
                        visiting.remove(constructor);
                        ok
                    }
                },
            },
            (None, Some(e)) => match (
                is_builtin_option(e),
                e.type_params == 0,
                type_arguments.is_empty(),
            ) {
                (true, _, _) => true,
                (false, true, true) => match visiting.insert(*constructor) {
                    false => false,
                    true => {
                        let ok = e.variants.first().is_some_and(|v| {
                            v.field_types
                                .iter()
                                .all(|f| type_supports_inhabited_inner(f, ctx, visiting))
                        });
                        visiting.remove(constructor);
                        ok
                    }
                },
                (false, _, _) => false,
            },
            (None, None) => false,
        },
        VerificationType::Parameter(_)
        | VerificationType::Function { .. }
        | VerificationType::SelfType
        | VerificationType::Unknown => false,
    }
}

fn type_supports_buri_eq(ty: &VerificationType, ctx: &ExportCtx<'_>) -> bool {
    type_supports_buri_eq_inner(ty, ctx, &mut HashSet::new())
}

fn type_supports_buri_eq_inner(
    ty: &VerificationType,
    ctx: &ExportCtx<'_>,
    visiting: &mut HashSet<TyConId>,
) -> bool {
    match ty {
        VerificationType::Primitive(p) => *p != Prim::U128,
        VerificationType::Unit | VerificationType::Context { .. } => true,
        VerificationType::Tuple(elems) => elems
            .iter()
            .all(|e| type_supports_buri_eq_inner(e, ctx, visiting)),
        VerificationType::Array(inner) => type_supports_buri_eq_inner(inner, ctx, visiting),
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => {
            match type_arguments
                .iter()
                .all(|a| type_supports_buri_eq_inner(a, ctx, visiting))
            {
                false => return false,
                true => {}
            }
            match (
                ctx.program.structs.get(constructor),
                ctx.program.enums.get(constructor),
            ) {
                (Some(s), _) => match (is_builtin_collection_name(&s.name), s.type_params == 0) {
                    (true, _) => true,
                    (false, false) => false,
                    (false, true) => match visiting.insert(*constructor) {
                        false => false,
                        true => {
                            let ok = s
                                .field_types
                                .iter()
                                .all(|f| type_supports_buri_eq_inner(f, ctx, visiting));
                            visiting.remove(constructor);
                            ok
                        }
                    },
                },
                (None, Some(e)) => match (
                    is_builtin_option(e),
                    e.type_params == 0,
                    e.variants.is_empty(),
                ) {
                    (true, _, _) => true,
                    (false, true, false) => match visiting.insert(*constructor) {
                        false => false,
                        true => {
                            let ok = e.variants.iter().all(|v| {
                                v.field_types
                                    .iter()
                                    .all(|f| type_supports_buri_eq_inner(f, ctx, visiting))
                            });
                            visiting.remove(constructor);
                            ok
                        }
                    },
                    (false, _, _) => false,
                },
                (None, None) => false,
            }
        }
        VerificationType::Parameter(_)
        | VerificationType::Function { .. }
        | VerificationType::SelfType
        | VerificationType::Unknown => false,
    }
}

fn lean_type(ty: &VerificationType, ctx: &ExportCtx<'_>) -> Result<String, &'static str> {
    match ty {
        VerificationType::Primitive(p) => match p {
            Prim::I8
            | Prim::I16
            | Prim::I32
            | Prim::I64
            | Prim::I128
            | Prim::U8
            | Prim::U16
            | Prim::U32
            | Prim::U64 => Ok("Int".to_string()),
            Prim::U128 => Err("U128 is unsupported in Lean 4 export"),
            Prim::Bool => Ok("Bool".to_string()),
            Prim::Char => Ok("Char".to_string()),
            Prim::Str | Prim::Template => Ok("String".to_string()),
            Prim::F32 | Prim::F64 => Ok("BuriFloat".to_string()),
        },
        VerificationType::Unit | VerificationType::Context { .. } => Ok("Unit".to_string()),
        VerificationType::Parameter(idx) => Ok(format!("T_{idx}")),
        VerificationType::Tuple(elems) => match elems.is_empty() {
            true => Ok("Unit".to_string()),
            false => {
                let mut parts = Vec::with_capacity(elems.len());
                for e in elems {
                    parts.push(lean_type(e, ctx)?);
                }
                Ok(format!("({})", parts.join(" × ")))
            }
        },
        VerificationType::Array(elem) => Ok(format!("List ({})", lean_type(elem, ctx)?)),
        VerificationType::Function {
            parameters,
            return_type,
        } => {
            let ret = lean_type(return_type, ctx)?;
            match parameters.is_empty() {
                true => Ok(format!("(Unit → {ret})")),
                false => {
                    let mut acc = ret;
                    for p in parameters.iter().rev() {
                        let pty = lean_type(p, ctx)?;
                        acc = format!("({pty} → {acc})");
                    }
                    Ok(acc)
                }
            }
        }
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => match (
            ctx.program.structs.get(constructor),
            ctx.program.enums.get(constructor),
        ) {
            (Some(s), _) => {
                match (
                    is_builtin_map_name(&s.name),
                    is_builtin_set_name(&s.name),
                    type_arguments.as_slice(),
                ) {
                    (true, _, [k, v]) => {
                        let lk = lean_type(k, ctx)?;
                        let lv = lean_type(v, ctx)?;
                        return Ok(format!("List ({lk} × {lv})"));
                    }
                    (_, true, [t]) => {
                        let lt = lean_type(t, ctx)?;
                        return Ok(format!("List ({lt})"));
                    }
                    _ => {}
                }
                let sname = ctx
                    .names
                    .structs
                    .get(constructor)
                    .cloned()
                    .unwrap_or_else(|| sanitize_ident(&s.name));
                format_type_app(sname, type_arguments, ctx)
            }
            (None, Some(e)) => match is_builtin_option(e) {
                true => match type_arguments.first() {
                    Some(inner) => Ok(format!("Option ({})", lean_type(inner, ctx)?)),
                    None => Ok("Option Unit".to_string()),
                },
                false => {
                    let ename = ctx
                        .names
                        .enums
                        .get(constructor)
                        .cloned()
                        .unwrap_or_else(|| sanitize_ident(&e.name));
                    format_type_app(ename, type_arguments, ctx)
                }
            },
            (None, None) => Err("unknown named type in Lean 4 export"),
        },
        VerificationType::SelfType | VerificationType::Unknown => {
            Err("unsupported type in Lean 4 export")
        }
    }
}

fn format_type_app(
    base: String,
    type_arguments: &[VerificationType],
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    match type_arguments.is_empty() {
        true => Ok(base),
        false => {
            let mut args = Vec::with_capacity(type_arguments.len());
            for a in type_arguments {
                args.push(format!("({})", lean_type(a, ctx)?));
            }
            Ok(format!("({base} {})", args.join(" ")))
        }
    }
}

fn explicit_type_param_decl(count: usize) -> String {
    match count == 0 {
        true => String::new(),
        false => {
            let mut parts = Vec::with_capacity(count);
            for i in 0..count {
                parts.push(format!("(T_{i} : Type)"));
            }
            format!(" {}", parts.join(" "))
        }
    }
}

fn implicit_type_param_decl(count: usize) -> String {
    match count == 0 {
        true => String::new(),
        false => {
            let mut parts = Vec::with_capacity(count);
            for i in 0..count {
                parts.push(format!("{{T_{i} : Type}}"));
            }
            format!(" {}", parts.join(" "))
        }
    }
}

/// Recursively emit value-level range and struct invariants for any type
/// (primitives, structs, tuples, and lists).
fn type_value_invariant(
    ty: &VerificationType,
    expr_str: &str,
    ctx: &ExportCtx<'_>,
    depth: usize,
) -> Option<String> {
    match ty {
        VerificationType::Primitive(p) => crate::verifier::integer_range(*p)
            .map(|(lo, hi)| format!("({lo} ≤ {expr_str} ∧ {expr_str} ≤ {hi})")),
        VerificationType::Constructed { constructor, .. } => {
            match ctx.program.structs.get(constructor) {
                Some(s) => match struct_has_inv_def(s, ctx) {
                    true => {
                        let sname = ctx
                            .names
                            .structs
                            .get(constructor)
                            .cloned()
                            .unwrap_or_else(|| sanitize_ident(&s.name));
                        Some(format!("({sname}_inv {expr_str})"))
                    }
                    false => None,
                },
                None => None,
            }
        }
        VerificationType::Tuple(elems) => {
            let mut clauses = Vec::new();
            for (idx, e) in elems.iter().enumerate() {
                let proj = tuple_proj_expr(expr_str, idx, elems.len());
                match type_value_invariant(e, &proj, ctx, depth.saturating_add(1)) {
                    Some(c) => clauses.push(c),
                    None => {}
                }
            }
            match clauses.is_empty() {
                true => None,
                false => Some(format!("({})", clauses.join(" ∧ "))),
            }
        }
        VerificationType::Array(inner) => {
            let evar = format!("el_{depth}");
            type_value_invariant(inner, &evar, ctx, depth.saturating_add(1))
                .map(|c| format!("(∀ {evar}, {evar} ∈ {expr_str} → {c})"))
        }
        VerificationType::Parameter(_)
        | VerificationType::Function { .. }
        | VerificationType::Context { .. }
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => None,
    }
}

fn tuple_proj_expr(base: &str, index: usize, total: usize) -> String {
    let mut acc = base.to_string();
    for _ in 0..index {
        acc = format!("({acc}.2)");
    }
    match index.saturating_add(1) < total {
        true => format!("({acc}.1)"),
        false => acc,
    }
}

fn emit_enum(out: &mut String, e: &VerificationEnum, ctx: &mut ExportCtx<'_>) {
    match is_builtin_option(e) {
        true => {
            ctx.exported_types.insert(e.id, true);
            return;
        }
        false => {}
    }
    let ename = ctx
        .names
        .enums
        .get(&e.id)
        .cloned()
        .unwrap_or_else(|| sanitize_ident(&e.name));
    let mut variant_lines = Vec::with_capacity(e.variants.len());
    let mut all_dec_eq = e.type_params == 0;
    let mut digest_input = format!("enum:{}:{}", e.name, e.type_params);
    for (vidx, variant) in e.variants.iter().enumerate() {
        let mut field_decls = Vec::with_capacity(variant.field_types.len());
        let _ = write!(digest_input, "|{}:", variant.name);
        for (fidx, fty) in variant.field_types.iter().enumerate() {
            let lty = match lean_type(fty, ctx) {
                Ok(t) => t,
                Err(reason) => {
                    ctx.exported_types.insert(e.id, false);
                    ctx.manifest.omissions.push(LeanManifestOmission {
                        item: e.name.clone(),
                        reason: reason.to_string(),
                        span_start: e.span.start,
                        span_end: e.span.end,
                    });
                    return;
                }
            };
            match type_supports_decidable_eq(fty, ctx) {
                true => {}
                false => all_dec_eq = false,
            }
            let _ = write!(digest_input, "{lty},");
            field_decls.push(format!("(f_{fidx} : {lty})"));
        }
        let vname = format!("v_{vidx}_{}", sanitize_raw(&variant.name));
        let fields_str = match field_decls.is_empty() {
            true => String::new(),
            false => format!(" {}", field_decls.join(" ")),
        };
        variant_lines.push(format!("  | {vname}{fields_str}"));
    }
    let tparams = explicit_type_param_decl(e.type_params);
    let _ = writeln!(out, "inductive {ename}{tparams} where");
    for line in &variant_lines {
        let _ = writeln!(out, "{line}");
    }
    let self_ty = VerificationType::Constructed {
        constructor: e.id,
        type_arguments: Vec::new(),
    };
    let first_inhabited = match e.type_params == 0 {
        true => type_supports_inhabited(&self_ty, ctx),
        false => false,
    };
    let can_buri_eq = match e.type_params == 0 {
        true => type_supports_buri_eq(&self_ty, ctx),
        false => false,
    };
    match (all_dec_eq, first_inhabited) {
        (true, true) => {
            let _ = writeln!(out, "  deriving DecidableEq, Inhabited");
        }
        (true, false) => {
            let _ = writeln!(out, "  deriving DecidableEq");
        }
        (false, true) => {
            let _ = writeln!(out, "  deriving Inhabited");
        }
        (false, false) => {}
    }
    let _ = writeln!(out);
    match can_buri_eq {
        true => {
            let _ = writeln!(out, "instance : BuriEq {ename} where");
            let _ = writeln!(out, "  beq a b := match a, b with");
            for (vidx, variant) in e.variants.iter().enumerate() {
                let vname = format!("v_{vidx}_{}", sanitize_raw(&variant.name));
                match variant.field_types.is_empty() {
                    true => {
                        let _ = writeln!(out, "    | .{vname}, .{vname} => true");
                    }
                    false => {
                        let lhs_vars: Vec<String> = (0..variant.field_types.len())
                            .map(|i| format!("a_{i}"))
                            .collect();
                        let rhs_vars: Vec<String> = (0..variant.field_types.len())
                            .map(|i| format!("b_{i}"))
                            .collect();
                        let checks: Vec<String> = (0..variant.field_types.len())
                            .map(|i| format!("BuriEq.beq a_{i} b_{i}"))
                            .collect();
                        let _ = writeln!(
                            out,
                            "    | .{vname} {}, .{vname} {} => {}",
                            lhs_vars.join(" "),
                            rhs_vars.join(" "),
                            checks.join(" && ")
                        );
                    }
                }
            }
            match e.variants.len() > 1 {
                true => {
                    let _ = writeln!(out, "    | _, _ => false");
                }
                false => {}
            }
            let _ = writeln!(out, "  beq_refl := by intro x; cases x <;> simp\n");
        }
        false => {}
    }
    ctx.exported_types.insert(e.id, true);
    ctx.manifest.definitions.push(LeanManifestDefinition {
        name: e.name.clone(),
        lean_name: format!("BuriModel.{ename}"),
        kind: "enum",
        file: e.span.file.0,
        span_start: e.span.start,
        span_end: e.span.end,
        ir_digest: digest_str(&digest_input),
    });
}

fn emit_struct(
    out: &mut String,
    s: &VerificationStruct,
    ctx: &mut ExportCtx<'_>,
    diagnostics: &mut Diagnostics,
) {
    match is_builtin_collection_name(&s.name) {
        true => return,
        false => {}
    }
    let sname = ctx
        .names
        .structs
        .get(&s.id)
        .cloned()
        .unwrap_or_else(|| sanitize_ident(&s.name));
    let mut field_lines = Vec::with_capacity(s.field_types.len());
    let mut inv_clauses = Vec::new();
    let mut all_dec_eq = s.type_params == 0;
    let mut digest_input = format!("struct:{}:{}", s.name, s.type_params);

    for (idx, fty) in s.field_types.iter().enumerate() {
        let lty = match lean_type(fty, ctx) {
            Ok(t) => t,
            Err(reason) => {
                ctx.exported_types.insert(s.id, false);
                ctx.manifest.omissions.push(LeanManifestOmission {
                    item: s.name.clone(),
                    reason: reason.to_string(),
                    span_start: s.span.start,
                    span_end: s.span.end,
                });
                match s.invariants.first() {
                    Some(inv) => {
                        diagnostics.push(
                            Diagnostic::error(
                                inv.span,
                                format!(
                                    "cannot export struct `{}` with invariant to Lean 4: {reason}",
                                    s.name
                                ),
                            )
                            .with_code("verification-failed"),
                        );
                    }
                    None => {}
                }
                return;
            }
        };
        match type_supports_decidable_eq(fty, ctx) {
            true => {}
            false => all_dec_eq = false,
        }
        let _ = write!(digest_input, "|f{idx}:{lty}");
        field_lines.push(format!("  f_{idx} : {lty}"));
        match type_value_invariant(fty, &format!("self_val.f_{idx}"), ctx, 0) {
            Some(c) => inv_clauses.push(c),
            None => {}
        }
    }
    let tparams = explicit_type_param_decl(s.type_params);
    let _ = writeln!(out, "structure {sname}{tparams} where");
    for line in &field_lines {
        let _ = writeln!(out, "{line}");
    }
    let self_ty = VerificationType::Constructed {
        constructor: s.id,
        type_arguments: Vec::new(),
    };
    let can_inhabited = match s.type_params == 0 {
        true => type_supports_inhabited(&self_ty, ctx),
        false => false,
    };
    let can_buri_eq = match s.type_params == 0 {
        true => type_supports_buri_eq(&self_ty, ctx),
        false => false,
    };
    match (all_dec_eq, can_inhabited) {
        (true, true) => {
            let _ = writeln!(out, "  deriving DecidableEq, Inhabited");
        }
        (true, false) => {
            let _ = writeln!(out, "  deriving DecidableEq");
        }
        (false, true) => {
            let _ = writeln!(out, "  deriving Inhabited");
        }
        (false, false) => {}
    }
    let _ = writeln!(out);
    match can_buri_eq {
        true => {
            let _ = writeln!(out, "instance : BuriEq {sname} where");
            match s.field_types.is_empty() {
                true => {
                    let _ = writeln!(out, "  beq _ _ := true");
                    let _ = writeln!(out, "  beq_refl := by intro _; rfl\n");
                }
                false => {
                    let checks: Vec<String> = (0..s.field_types.len())
                        .map(|i| format!("BuriEq.beq a.f_{i} b.f_{i}"))
                        .collect();
                    let _ = writeln!(out, "  beq a b := {}", checks.join(" && "));
                    let _ = writeln!(out, "  beq_refl := by intro x; simp\n");
                }
            }
        }
        false => {}
    }
    ctx.exported_types.insert(s.id, true);

    match (!s.invariants.is_empty(), s.self_variable) {
        (true, Some(self_var)) => {
            let mut env = HashMap::new();
            env.insert(self_var, "self_val".to_string());
            for inv in &s.invariants {
                match emit_prop(&inv.expression, &env, None, ctx) {
                    Ok(p) => {
                        let _ = write!(digest_input, "|inv:{p}");
                        inv_clauses.push(p);
                    }
                    Err(reason) => {
                        record_omission(ctx, diagnostics, inv.span, &s.name, reason);
                        return;
                    }
                }
            }
        }
        _ => {}
    }

    match inv_clauses.is_empty() {
        false => {
            let inv_name = format!("{sname}_inv");
            let imp_tparams = implicit_type_param_decl(s.type_params);
            let self_ty = match s.type_params == 0 {
                true => sname.clone(),
                false => {
                    let targs: Vec<String> = (0..s.type_params).map(|i| format!("T_{i}")).collect();
                    format!("({sname} {})", targs.join(" "))
                }
            };
            let _ = writeln!(
                out,
                "def {inv_name}{imp_tparams} (self_val : {self_ty}) : Prop :=\n  {}\n",
                inv_clauses.join(" ∧ ")
            );
            ctx.unfold_defs.push(inv_name);
        }
        true => {}
    }

    ctx.manifest.definitions.push(LeanManifestDefinition {
        name: s.name.clone(),
        lean_name: format!("BuriModel.{sname}"),
        kind: "struct",
        file: s.span.file.0,
        span_start: s.span.start,
        span_end: s.span.end,
        ir_digest: digest_str(&digest_input),
    });
}

fn struct_has_inv_def(s: &VerificationStruct, ctx: &ExportCtx<'_>) -> bool {
    match s.invariants.is_empty() {
        false => true,
        true => s
            .field_types
            .iter()
            .any(|fty| type_value_invariant(fty, "x", ctx, 0).is_some()),
    }
}

fn emit_constant(
    out: &mut String,
    c: &VerificationConstant,
    emit_theorems: bool,
    ctx: &mut ExportCtx<'_>,
    diagnostics: &mut Diagnostics,
) {
    let lty = match lean_type(&c.type_, ctx) {
        Ok(t) => t,
        Err(reason) => {
            match emit_theorems {
                true => record_omission(ctx, diagnostics, c.span, &c.name, reason),
                false => ctx.manifest.omissions.push(LeanManifestOmission {
                    item: c.name.clone(),
                    reason: reason.to_string(),
                    span_start: c.span.start,
                    span_end: c.span.end,
                }),
            }
            return;
        }
    };
    let env = HashMap::new();
    let body_lean = match emit_expr(&c.body, &env, None, ctx) {
        Ok(e) => e,
        Err(reason) => {
            match emit_theorems {
                true => record_omission(ctx, diagnostics, c.span, &c.name, reason),
                false => ctx.manifest.omissions.push(LeanManifestOmission {
                    item: c.name.clone(),
                    reason: reason.to_string(),
                    span_start: c.span.start,
                    span_end: c.span.end,
                }),
            }
            return;
        }
    };
    let cname = ctx
        .names
        .constants
        .get(&c.id)
        .cloned()
        .unwrap_or_else(|| sanitize_ident(&c.name));
    let _ = writeln!(out, "def {cname} : {lty} :=\n  {body_lean}\n");
    ctx.unfold_defs.push(cname.clone());
    ctx.manifest.definitions.push(LeanManifestDefinition {
        name: c.name.clone(),
        lean_name: format!("BuriModel.{cname}"),
        kind: "constant",
        file: c.span.file.0,
        span_start: c.span.start,
        span_end: c.span.end,
        ir_digest: digest_str(&format!("const:{}:{lty}:{body_lean}", c.name)),
    });

    match emit_theorems {
        true => {
            let mut obs = Vec::new();
            let mut path_hyps = Vec::new();
            let mut extra_binders = Vec::new();
            match collect_body_obligations(
                &c.body,
                &env,
                None,
                None,
                ctx,
                &mut extra_binders,
                &mut path_hyps,
                &mut obs,
            ) {
                Ok(()) => {}
                Err(reason) => {
                    record_omission(ctx, diagnostics, c.span, &c.name, reason);
                    return;
                }
            }
            for (idx, ob) in obs.into_iter().enumerate() {
                let thm_name = format!("{cname}_{}_{idx}", ob.suffix);
                let full_sig = append_binders("", &ob.extra_binders);
                emit_theorem(
                    out,
                    &thm_name,
                    &full_sig,
                    &ob.path_hyps,
                    &ob.goal,
                    &ctx.unfold_defs,
                );
                record_theorem(ctx, &thm_name, ob.kind, &c.name, ob.span);
            }
        }
        false => {}
    }
}

fn emit_function_and_theorems(
    out: &mut String,
    func: &VerificationFunction,
    emit_theorems: bool,
    ctx: &mut ExportCtx<'_>,
    diagnostics: &mut Diagnostics,
) {
    let body = match &func.body {
        Some(body) => body,
        None => {
            match (emit_theorems, func.is_stdlib) {
                (true, false) => ctx.manifest.omissions.push(LeanManifestOmission {
                    item: func.name.clone(),
                    reason: "bodyless function omitted from Lean 4 export".to_string(),
                    span_start: func.span.start,
                    span_end: func.span.end,
                }),
                _ => {}
            }
            return;
        }
    };
    let fname = ctx
        .names
        .functions
        .get(&func.id)
        .cloned()
        .unwrap_or_else(|| sanitize_ident(&func.name));
    let mut env = HashMap::new();
    let mut params_decl = Vec::new();
    let mut param_bounds = Vec::new();
    let mut transition_params: Vec<(TyConId, String)> = Vec::new();

    for &pvar in &func.parameters {
        let local = match func.locals.iter().find(|l| l.id == pvar) {
            Some(local) => local,
            None => return,
        };
        let lty = match lean_type(&local.type_, ctx) {
            Ok(t) => t,
            Err(reason) => {
                match emit_theorems {
                    true => record_omission(ctx, diagnostics, local.span, &func.name, reason),
                    false => ctx.manifest.omissions.push(LeanManifestOmission {
                        item: func.name.clone(),
                        reason: reason.to_string(),
                        span_start: local.span.start,
                        span_end: local.span.end,
                    }),
                }
                return;
            }
        };
        let pname = sanitize_ident(&format!("{}_{}", local.name, pvar.0));
        match type_value_invariant(&local.type_, &pname, ctx, 0) {
            Some(inv) => param_bounds.push(inv),
            None => {}
        }
        match local.type_ {
            VerificationType::Constructed { constructor, .. } => {
                match ctx.program.structs.get(&constructor) {
                    Some(s) => match s.transitions.is_empty() {
                        false => transition_params.push((constructor, pname.clone())),
                        true => {}
                    },
                    None => {}
                }
            }
            VerificationType::Primitive(_)
            | VerificationType::Parameter(_)
            | VerificationType::Tuple(_)
            | VerificationType::Array(_)
            | VerificationType::Function { .. }
            | VerificationType::Context { .. }
            | VerificationType::Unit
            | VerificationType::SelfType
            | VerificationType::Unknown => {}
        }
        env.insert(pvar, pname.clone());
        params_decl.push(format!("({pname} : {lty})"));
    }

    let ret_lty = match lean_type(&func.return_type, ctx) {
        Ok(t) => t,
        Err(reason) => {
            match emit_theorems {
                true => record_omission(ctx, diagnostics, func.span, &func.name, reason),
                false => ctx.manifest.omissions.push(LeanManifestOmission {
                    item: func.name.clone(),
                    reason: reason.to_string(),
                    span_start: func.span.start,
                    span_end: func.span.end,
                }),
            }
            return;
        }
    };

    let is_recursive = expr_calls_fn(body, func.id);
    let rec_measure = match (is_recursive, &func.recurses) {
        (true, Some(rec)) => match emit_expr(&rec.expression, &env, Some(&env), ctx) {
            Ok(m) => Some((m, rec.span)),
            Err(reason) => {
                record_omission(ctx, diagnostics, rec.span, &func.name, reason);
                return;
            }
        },
        (true, None) => {
            record_omission(
                ctx,
                diagnostics,
                func.span,
                &func.name,
                "unmeasured recursive function unsupported in Lean 4 export",
            );
            return;
        }
        (false, Some(rec)) => match emit_expr(&rec.expression, &env, Some(&env), ctx) {
            Ok(m) => Some((m, rec.span)),
            Err(reason) => {
                record_omission(ctx, diagnostics, rec.span, &func.name, reason);
                return;
            }
        },
        (false, None) => None,
    };

    let body_lean = match emit_expr(body, &env, None, ctx) {
        Ok(e) => e,
        Err(reason) => {
            match emit_theorems {
                true => record_omission(ctx, diagnostics, body.span, &func.name, reason),
                false => ctx.manifest.omissions.push(LeanManifestOmission {
                    item: func.name.clone(),
                    reason: reason.to_string(),
                    span_start: body.span.start,
                    span_end: body.span.end,
                }),
            }
            return;
        }
    };

    let tparams = implicit_type_param_decl(func.type_params);
    let sig = match (tparams.is_empty(), params_decl.is_empty()) {
        (true, true) => String::new(),
        (false, true) => tparams,
        (true, false) => format!(" {}", params_decl.join(" ")),
        (false, false) => format!("{tparams} {}", params_decl.join(" ")),
    };
    match (is_recursive, &rec_measure) {
        (true, Some((m, _))) => {
            let default_val = lean_default_for_type(&func.return_type);
            let _ = writeln!(
                out,
                "def {fname}{sig} : {ret_lty} :=\n  if ({m}) < 0 then {default_val} else {body_lean}\ntermination_by ({m}).toNat\ndecreasing_by all_goals omega\n"
            );
        }
        _ => {
            let _ = writeln!(out, "def {fname}{sig} : {ret_lty} :=\n  {body_lean}\n");
            ctx.unfold_defs.push(fname.clone());
        }
    }

    ctx.manifest.definitions.push(LeanManifestDefinition {
        name: func.name.clone(),
        lean_name: format!("BuriModel.{fname}"),
        kind: "function",
        file: func.span.file.0,
        span_start: func.span.start,
        span_end: func.span.end,
        ir_digest: digest_str(&format!("fn:{}:{sig}:{ret_lty}:{body_lean}", func.name)),
    });

    match emit_theorems {
        true => {}
        false => return,
    }

    let mut hyps = param_bounds;
    for req in &func.requires {
        match emit_prop(&req.expression, &env, Some(&env), ctx) {
            Ok(p) => hyps.push(p),
            Err(reason) => {
                record_omission(ctx, diagnostics, req.span, &func.name, reason);
                return;
            }
        }
    }

    let call_args: Vec<String> = func
        .parameters
        .iter()
        .filter_map(|p| env.get(p).cloned())
        .collect();
    let call_expr = match call_args.is_empty() {
        true => fname.clone(),
        false => format!("({fname} {})", call_args.join(" ")),
    };

    let mut post_env = env.clone();
    match func.return_variable {
        Some(ret_var) => {
            post_env.insert(ret_var, call_expr.clone());
        }
        None => {}
    }

    // A. Emit body safety & contract obligations (checked arithmetic, div/rem,
    //    list bounds, struct construction invariants, callee requires, recursion decrease,
    //    including inside closures).
    let mut body_obs = Vec::new();
    let mut path_hyps = hyps.clone();
    let mut extra_binders = Vec::new();
    match collect_body_obligations(
        body,
        &env,
        Some(&env),
        Some(func),
        ctx,
        &mut extra_binders,
        &mut path_hyps,
        &mut body_obs,
    ) {
        Ok(()) => {}
        Err(reason) => {
            record_omission(ctx, diagnostics, body.span, &func.name, reason);
            return;
        }
    }
    for (idx, ob) in body_obs.into_iter().enumerate() {
        let thm_name = format!("{fname}_{}_{idx}", ob.suffix);
        let full_sig = append_binders(&sig, &ob.extra_binders);
        emit_theorem(
            out,
            &thm_name,
            &full_sig,
            &ob.path_hyps,
            &ob.goal,
            &ctx.unfold_defs,
        );
        record_theorem(ctx, &thm_name, ob.kind, &func.name, ob.span);
    }

    // B. Emit termination measure non-negativity obligation if `recurses` is declared.
    match rec_measure {
        Some((measure_lean, rec_span)) => {
            let thm_name = format!("{fname}_term_nonneg");
            let goal = format!("(0 ≤ {measure_lean})");
            emit_theorem(out, &thm_name, &sig, &hyps, &goal, &ctx.unfold_defs);
            record_theorem(ctx, &thm_name, "termination_nonneg", &func.name, rec_span);
        }
        None => {}
    }

    // C. Emit `ensures` theorems.
    for (idx, ens) in func.ensures.iter().enumerate() {
        let goal = match emit_prop(&ens.expression, &post_env, Some(&env), ctx) {
            Ok(p) => p,
            Err(reason) => {
                record_omission(ctx, diagnostics, ens.span, &func.name, reason);
                return;
            }
        };
        let thm_name = format!("{fname}_ensures_{idx}");
        emit_theorem(out, &thm_name, &sig, &hyps, &goal, &ctx.unfold_defs);
        record_theorem(ctx, &thm_name, "ensures", &func.name, ens.span);
    }

    // D. Emit struct transition theorems when returning a transition-bearing struct
    //    matching one or more parameters of the same struct type.
    match func.return_type {
        VerificationType::Constructed { constructor, .. } => {
            match ctx.program.structs.get(&constructor) {
                Some(s) => match (!s.transitions.is_empty(), s.self_variable) {
                    (true, Some(self_var)) => {
                        for (p_idx, (p_con, p_name)) in transition_params.iter().enumerate() {
                            match *p_con == constructor {
                                true => {}
                                false => continue,
                            }
                            let mut trans_post = HashMap::new();
                            trans_post.insert(self_var, call_expr.clone());
                            let mut trans_old = HashMap::new();
                            trans_old.insert(self_var, p_name.clone());
                            for (tidx, tr) in s.transitions.iter().enumerate() {
                                match emit_prop(&tr.expression, &trans_post, Some(&trans_old), ctx)
                                {
                                    Ok(goal) => {
                                        let thm_name = format!("{fname}_transition_{p_idx}_{tidx}");
                                        emit_theorem(
                                            out,
                                            &thm_name,
                                            &sig,
                                            &hyps,
                                            &goal,
                                            &ctx.unfold_defs,
                                        );
                                        record_theorem(
                                            ctx,
                                            &thm_name,
                                            "transition",
                                            &func.name,
                                            tr.span,
                                        );
                                    }
                                    Err(reason) => {
                                        record_omission(
                                            ctx,
                                            diagnostics,
                                            tr.span,
                                            &func.name,
                                            reason,
                                        );
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                },
                None => {}
            }
        }
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Tuple(_)
        | VerificationType::Array(_)
        | VerificationType::Function { .. }
        | VerificationType::Context { .. }
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => {}
    }
}

fn append_binders(base_sig: &str, extra: &[(String, String)]) -> String {
    match extra.is_empty() {
        true => base_sig.to_string(),
        false => {
            let mut out = base_sig.to_string();
            for (name, ty) in extra {
                let _ = write!(out, " ({name} : {ty})");
            }
            out
        }
    }
}

fn emit_refinement(
    out: &mut String,
    refinement: &VerificationRefinement,
    ctx: &mut ExportCtx<'_>,
    diagnostics: &mut Diagnostics,
) {
    let rname = sanitize_ident(&format!("refinement_{}", refinement.name));
    let mut proj_name = None;
    match &refinement.project {
        Some(proj) => {
            let mut penv = HashMap::new();
            let mut pdecls = Vec::new();
            for &pvar in &proj.parameters {
                let local = match proj.locals.iter().find(|l| l.id == pvar) {
                    Some(l) => l,
                    None => return,
                };
                let lty = match lean_type(&local.type_, ctx) {
                    Ok(t) => t,
                    Err(reason) => {
                        record_omission(ctx, diagnostics, local.span, &refinement.name, reason);
                        return;
                    }
                };
                let pname = sanitize_ident(&format!("{}_{}", local.name, pvar.0));
                penv.insert(pvar, pname.clone());
                pdecls.push(format!("({pname} : {lty})"));
            }
            let ret_ty = match lean_type(&proj.abstract_type, ctx) {
                Ok(t) => t,
                Err(reason) => {
                    record_omission(ctx, diagnostics, proj.span, &refinement.name, reason);
                    return;
                }
            };
            let pbody = match emit_expr(&proj.body, &penv, None, ctx) {
                Ok(b) => b,
                Err(reason) => {
                    record_omission(ctx, diagnostics, proj.span, &refinement.name, reason);
                    return;
                }
            };
            let pname = format!("{rname}_project");
            let _ = writeln!(
                out,
                "def {pname} {} : {ret_ty} :=\n  {pbody}\n",
                pdecls.join(" ")
            );
            ctx.unfold_defs.push(pname.clone());
            ctx.manifest.definitions.push(LeanManifestDefinition {
                name: format!("{}.project", refinement.name),
                lean_name: format!("BuriModel.{pname}"),
                kind: "refinement_project",
                file: proj.span.file.0,
                span_start: proj.span.start,
                span_end: proj.span.end,
                ir_digest: digest_str(&format!("proj:{pname}:{ret_ty}:{pbody}")),
            });
            proj_name = Some(pname);
        }
        None => {}
    }

    ctx.refinement_proj = proj_name.clone();
    for (idx, ob) in refinement.obligations.iter().enumerate() {
        let mut env = HashMap::new();
        let mut decls = Vec::new();
        let mut hyps = Vec::new();
        for &pvar in &ob.parameters {
            let local = match ob.locals.iter().find(|l| l.id == pvar) {
                Some(l) => l,
                None => continue,
            };
            let lty = match lean_type(&local.type_, ctx) {
                Ok(t) => t,
                Err(reason) => {
                    ctx.refinement_proj = None;
                    record_omission(ctx, diagnostics, local.span, &ob.name, reason);
                    return;
                }
            };
            let pname = sanitize_ident(&format!("{}_{}", local.name, pvar.0));
            match type_value_invariant(&local.type_, &pname, ctx, 0) {
                Some(inv) => hyps.push(inv),
                None => {}
            }
            env.insert(pvar, pname.clone());
            decls.push(format!("({pname} : {lty})"));
        }
        for req in &ob.requires {
            match emit_prop(&req.expression, &env, Some(&env), ctx) {
                Ok(p) => hyps.push(p),
                Err(reason) => {
                    ctx.refinement_proj = None;
                    record_omission(ctx, diagnostics, req.span, &ob.name, reason);
                    return;
                }
            }
        }
        let goal_res = match &ob.kind {
            VerificationRefinementObligationKind::InitMapsTo {
                concrete,
                abstract_,
            }
            | VerificationRefinementObligationKind::StepMapsTo {
                concrete,
                abstract_,
            } => match (
                &proj_name,
                emit_expr(concrete, &env, Some(&env), ctx),
                emit_expr(abstract_, &env, Some(&env), ctx),
            ) {
                (Some(pn), Ok(c), Ok(a)) => Ok(format!("({pn} ({c}) = {a})")),
                (None, _, _) => Err("refinement mapsTo requires project"),
                (_, Err(e), _) | (_, _, Err(e)) => Err(e),
            },
            VerificationRefinementObligationKind::InitEnsures { predicate }
            | VerificationRefinementObligationKind::StepEnsures { predicate } => {
                emit_prop(predicate, &env, Some(&env), ctx)
            }
            VerificationRefinementObligationKind::Internal {
                state_parameter_index,
                concrete,
                ..
            } => match (
                &proj_name,
                ob.parameters
                    .get(*state_parameter_index)
                    .and_then(|v| env.get(v)),
                emit_expr(concrete, &env, Some(&env), ctx),
            ) {
                (Some(pn), Some(st), Ok(c)) => Ok(format!("({pn} ({c}) = {pn} ({st}))")),
                (_, _, Err(e)) => Err(e),
                _ => Err("refinement internal requires project and state param"),
            },
        };
        match goal_res {
            Ok(goal) => {
                let sig = match decls.is_empty() {
                    true => String::new(),
                    false => format!(" {}", decls.join(" ")),
                };
                let thm_name = format!("{rname}_{}_{idx}", sanitize_raw(&ob.name));
                emit_theorem(out, &thm_name, &sig, &hyps, &goal, &ctx.unfold_defs);
                record_theorem(ctx, &thm_name, "refinement", &refinement.name, ob.span);
            }
            Err(reason) => {
                ctx.refinement_proj = None;
                record_omission(ctx, diagnostics, ob.span, &ob.name, reason);
                return;
            }
        }
    }
    ctx.refinement_proj = None;
}

#[allow(clippy::too_many_arguments)]
fn collect_body_obligations(
    expr: &VerificationExpression,
    env: &HashMap<VariableId, String>,
    entry_env: Option<&HashMap<VariableId, String>>,
    current_fn: Option<&VerificationFunction>,
    ctx: &ExportCtx<'_>,
    extra_binders: &mut Vec<(String, String)>,
    path_hyps: &mut Vec<String>,
    out: &mut Vec<BodyObligation>,
) -> Result<(), &'static str> {
    match &expr.kind {
        VerificationExpressionKind::Unary { operator, operand } => {
            collect_body_obligations(
                operand,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            match (*operator == VerificationUnaryOperator::Negate, &expr.type_) {
                (true, VerificationType::Primitive(p)) => {
                    match crate::verifier::integer_range(*p) {
                        Some((lo, hi)) => {
                            let op = emit_expr(operand, env, entry_env, ctx)?;
                            out.push(BodyObligation {
                                suffix: "arith",
                                kind: "arith_safety",
                                extra_binders: extra_binders.clone(),
                                path_hyps: path_hyps.clone(),
                                goal: format!("({lo} ≤ (-{op}) ∧ (-{op}) ≤ {hi})"),
                                span: expr.span,
                            });
                        }
                        None => {}
                    }
                }
                _ => {}
            }
            Ok(())
        }
        VerificationExpressionKind::Primitive {
            operator,
            primitive,
            arguments,
        } => {
            for a in arguments {
                collect_body_obligations(
                    a,
                    env,
                    entry_env,
                    current_fn,
                    ctx,
                    extra_binders,
                    path_hyps,
                    out,
                )?;
            }
            match (
                crate::verifier::integer_range(*primitive),
                arguments.as_slice(),
            ) {
                (Some((lo, hi)), [lhs, rhs]) => {
                    let l = emit_expr(lhs, env, entry_env, ctx)?;
                    let r = emit_expr(rhs, env, entry_env, ctx)?;
                    match operator {
                        VerificationPrimitiveOperator::Add => {
                            out.push(BodyObligation {
                                suffix: "arith",
                                kind: "arith_safety",
                                extra_binders: extra_binders.clone(),
                                path_hyps: path_hyps.clone(),
                                goal: format!("({lo} ≤ ({l} + {r}) ∧ ({l} + {r}) ≤ {hi})"),
                                span: expr.span,
                            });
                        }
                        VerificationPrimitiveOperator::Subtract => {
                            out.push(BodyObligation {
                                suffix: "arith",
                                kind: "arith_safety",
                                extra_binders: extra_binders.clone(),
                                path_hyps: path_hyps.clone(),
                                goal: format!("({lo} ≤ ({l} - {r}) ∧ ({l} - {r}) ≤ {hi})"),
                                span: expr.span,
                            });
                        }
                        VerificationPrimitiveOperator::Multiply => {
                            out.push(BodyObligation {
                                suffix: "arith",
                                kind: "arith_safety",
                                extra_binders: extra_binders.clone(),
                                path_hyps: path_hyps.clone(),
                                goal: format!("({lo} ≤ ({l} * {r}) ∧ ({l} * {r}) ≤ {hi})"),
                                span: expr.span,
                            });
                        }
                        VerificationPrimitiveOperator::Divide
                        | VerificationPrimitiveOperator::Remainder => {
                            let goal = match lo < 0 {
                                true => {
                                    format!("(({r} ≠ 0) ∧ ¬ ({l} = {lo} ∧ {r} = (-1 : Int)))")
                                }
                                false => format!("({r} ≠ 0)"),
                            };
                            out.push(BodyObligation {
                                suffix: "div",
                                kind: "div_safety",
                                extra_binders: extra_binders.clone(),
                                path_hyps: path_hyps.clone(),
                                goal,
                                span: expr.span,
                            });
                        }
                        VerificationPrimitiveOperator::BitwiseAnd
                        | VerificationPrimitiveOperator::BitwiseOr
                        | VerificationPrimitiveOperator::BitwiseXor
                        | VerificationPrimitiveOperator::StructuralEqual
                        | VerificationPrimitiveOperator::StructuralNotEqual
                        | VerificationPrimitiveOperator::FloatEqual
                        | VerificationPrimitiveOperator::FloatNotEqual
                        | VerificationPrimitiveOperator::LessThan
                        | VerificationPrimitiveOperator::LessThanOrEqual
                        | VerificationPrimitiveOperator::GreaterThan
                        | VerificationPrimitiveOperator::GreaterThanOrEqual => {}
                    }
                }
                _ => {}
            }
            Ok(())
        }
        VerificationExpressionKind::Let {
            pattern,
            value,
            body,
        } => {
            collect_body_obligations(
                value,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            let val_lean = emit_expr(value, env, entry_env, ctx)?;
            let mut next_env = env.clone();
            let saved_binders = extra_binders.len();
            let saved_hyps = path_hyps.len();
            match &pattern.kind {
                VerificationPatternKind::Wildcard => {}
                VerificationPatternKind::Bind {
                    variable,
                    subpattern: None,
                } => {
                    next_env.insert(*variable, val_lean);
                }
                VerificationPatternKind::Bind { .. }
                | VerificationPatternKind::Literal(_)
                | VerificationPatternKind::Tuple(_)
                | VerificationPatternKind::Struct { .. }
                | VerificationPatternKind::Variant { .. }
                | VerificationPatternKind::Array { .. }
                | VerificationPatternKind::Or(_)
                | VerificationPatternKind::Unsupported { .. } => {
                    bind_pattern_typed(pattern, &mut next_env, extra_binders, ctx)?;
                    match emit_pattern_as_expr(pattern, &next_env, ctx) {
                        Ok(pat_expr) => path_hyps.push(format!("({val_lean} = {pat_expr})")),
                        Err(_) => {}
                    }
                }
            }
            collect_body_obligations(
                body,
                &next_env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            extra_binders.truncate(saved_binders);
            path_hyps.truncate(saved_hyps);
            Ok(())
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_body_obligations(
                condition,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            let cp = emit_prop(condition, env, entry_env, ctx)?;
            let saved = path_hyps.len();
            path_hyps.push(cp.clone());
            collect_body_obligations(
                then_branch,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            path_hyps.truncate(saved);
            path_hyps.push(format!("(¬ {cp})"));
            collect_body_obligations(
                else_branch,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            path_hyps.truncate(saved);
            Ok(())
        }
        VerificationExpressionKind::And { left, right } => {
            collect_body_obligations(
                left,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            let lp = emit_prop(left, env, entry_env, ctx)?;
            let saved = path_hyps.len();
            path_hyps.push(lp);
            collect_body_obligations(
                right,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            path_hyps.truncate(saved);
            Ok(())
        }
        VerificationExpressionKind::Or { left, right } => {
            collect_body_obligations(
                left,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            let lp = emit_prop(left, env, entry_env, ctx)?;
            let saved = path_hyps.len();
            path_hyps.push(format!("(¬ {lp})"));
            collect_body_obligations(
                right,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            path_hyps.truncate(saved);
            Ok(())
        }
        VerificationExpressionKind::Struct {
            constructor,
            fields,
            ..
        } => {
            for f in fields {
                collect_body_obligations(
                    f,
                    env,
                    entry_env,
                    current_fn,
                    ctx,
                    extra_binders,
                    path_hyps,
                    out,
                )?;
            }
            match ctx.program.structs.get(constructor) {
                Some(s) => match struct_has_inv_def(s, ctx) {
                    true => {
                        let ctor_expr = emit_expr(expr, env, entry_env, ctx)?;
                        let sname = ctx
                            .names
                            .structs
                            .get(constructor)
                            .cloned()
                            .unwrap_or_else(|| sanitize_ident(&s.name));
                        out.push(BodyObligation {
                            suffix: "struct_inv",
                            kind: "struct_invariant",
                            extra_binders: extra_binders.clone(),
                            path_hyps: path_hyps.clone(),
                            goal: format!("({sname}_inv {ctor_expr})"),
                            span: expr.span,
                        });
                    }
                    false => {}
                },
                None => {}
            }
            Ok(())
        }
        VerificationExpressionKind::Call { callee, arguments } => {
            for a in arguments {
                collect_body_obligations(
                    a,
                    env,
                    entry_env,
                    current_fn,
                    ctx,
                    extra_binders,
                    path_hyps,
                    out,
                )?;
            }
            match callee {
                VerificationCallee::Direct { function, .. } => {
                    match ctx.program.functions.get(function) {
                        Some(callee_fn) => {
                            let mut callee_env = HashMap::new();
                            for (&pvar, arg_e) in callee_fn.parameters.iter().zip(arguments.iter())
                            {
                                let a = emit_expr(arg_e, env, entry_env, ctx)?;
                                callee_env.insert(pvar, a);
                            }
                            for req in &callee_fn.requires {
                                let goal = emit_prop(
                                    &req.expression,
                                    &callee_env,
                                    Some(&callee_env),
                                    ctx,
                                )?;
                                out.push(BodyObligation {
                                    suffix: "call_req",
                                    kind: "call_requires",
                                    extra_binders: extra_binders.clone(),
                                    path_hyps: path_hyps.clone(),
                                    goal,
                                    span: expr.span,
                                });
                            }
                            match current_fn {
                                Some(cfn) => {
                                    match (cfn.id == *function, &cfn.recurses, entry_env) {
                                        (true, Some(rec), Some(ee)) => {
                                            let before =
                                                emit_expr(&rec.expression, ee, Some(ee), ctx)?;
                                            let after = emit_expr(
                                                &rec.expression,
                                                &callee_env,
                                                Some(&callee_env),
                                                ctx,
                                            )?;
                                            out.push(BodyObligation {
                                                suffix: "term_dec",
                                                kind: "termination_decrease",
                                                extra_binders: extra_binders.clone(),
                                                path_hyps: path_hyps.clone(),
                                                goal: format!("({after} < {before})"),
                                                span: expr.span,
                                            });
                                        }
                                        _ => {}
                                    }
                                }
                                None => {}
                            }
                        }
                        None => {}
                    }
                }
                VerificationCallee::Known {
                    operation: KnownOperation::List(ListOperation::At),
                    ..
                } => match arguments.as_slice() {
                    [xs_e, idx_e] => {
                        let xs = emit_expr(xs_e, env, entry_env, ctx)?;
                        let idx = emit_expr(idx_e, env, entry_env, ctx)?;
                        out.push(BodyObligation {
                            suffix: "bounds",
                            kind: "list_bounds",
                            extra_binders: extra_binders.clone(),
                            path_hyps: path_hyps.clone(),
                            goal: format!("(0 ≤ {idx} ∧ {idx} < (({xs}).length : Int))"),
                            span: expr.span,
                        });
                    }
                    _ => {}
                },
                VerificationCallee::Known {
                    operation: KnownOperation::List(ListOperation::Slice),
                    ..
                } => match arguments.as_slice() {
                    [xs_e, lo_e, hi_e] => {
                        let xs = emit_expr(xs_e, env, entry_env, ctx)?;
                        let lo = emit_expr(lo_e, env, entry_env, ctx)?;
                        let hi = emit_expr(hi_e, env, entry_env, ctx)?;
                        out.push(BodyObligation {
                            suffix: "slice_bounds",
                            kind: "list_bounds",
                            extra_binders: extra_binders.clone(),
                            path_hyps: path_hyps.clone(),
                            goal: format!(
                                "(0 ≤ {lo} ∧ {lo} ≤ {hi} ∧ {hi} ≤ (({xs}).length : Int))"
                            ),
                            span: expr.span,
                        });
                    }
                    _ => {}
                },
                VerificationCallee::Known { .. }
                | VerificationCallee::Trait { .. }
                | VerificationCallee::RefinementProject
                | VerificationCallee::Opaque { .. } => {}
            }
            Ok(())
        }
        VerificationExpressionKind::Lambda {
            parameters, body, ..
        } => {
            let param_types = match &expr.type_ {
                VerificationType::Function {
                    parameters: ptys, ..
                } => ptys.as_slice(),
                VerificationType::Primitive(_)
                | VerificationType::Parameter(_)
                | VerificationType::Tuple(_)
                | VerificationType::Array(_)
                | VerificationType::Constructed { .. }
                | VerificationType::Context { .. }
                | VerificationType::Unit
                | VerificationType::SelfType
                | VerificationType::Unknown => &[],
            };
            let mut next_env = env.clone();
            let saved_binders = extra_binders.len();
            let saved_hyps = path_hyps.len();
            for (idx, &pvar) in parameters.iter().enumerate() {
                let pname = format!("lp_{}", pvar.0);
                let pty = param_types
                    .get(idx)
                    .ok_or("missing lambda parameter type in Lean 4 export")?;
                let lty = lean_type(pty, ctx)?;
                extra_binders.push((pname.clone(), lty));
                match type_value_invariant(pty, &pname, ctx, 0) {
                    Some(inv) => path_hyps.push(inv),
                    None => {}
                }
                next_env.insert(pvar, pname);
            }
            collect_body_obligations(
                body,
                &next_env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            extra_binders.truncate(saved_binders);
            path_hyps.truncate(saved_hyps);
            Ok(())
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            collect_body_obligations(
                scrutinee,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            let scr_lean = emit_expr(scrutinee, env, entry_env, ctx)?;
            for arm in arms {
                let mut arm_env = env.clone();
                let saved_binders = extra_binders.len();
                let saved_hyps = path_hyps.len();
                bind_pattern_typed(&arm.pattern, &mut arm_env, extra_binders, ctx)?;
                match emit_pattern_as_expr(&arm.pattern, &arm_env, ctx) {
                    Ok(pat_expr) => {
                        path_hyps.push(format!("({scr_lean} = {pat_expr})"));
                    }
                    Err(_) => {}
                }
                match &arm.guard {
                    Some(g) => {
                        collect_body_obligations(
                            g,
                            &arm_env,
                            entry_env,
                            current_fn,
                            ctx,
                            extra_binders,
                            path_hyps,
                            out,
                        )?;
                        let gp = emit_prop(g, &arm_env, entry_env, ctx)?;
                        path_hyps.push(gp);
                    }
                    None => {}
                }
                collect_body_obligations(
                    &arm.body,
                    &arm_env,
                    entry_env,
                    current_fn,
                    ctx,
                    extra_binders,
                    path_hyps,
                    out,
                )?;
                extra_binders.truncate(saved_binders);
                path_hyps.truncate(saved_hyps);
            }
            Ok(())
        }
        VerificationExpressionKind::Field { base, .. }
        | VerificationExpressionKind::TupleIndex { base, .. }
        | VerificationExpressionKind::Old(base) => collect_body_obligations(
            base,
            env,
            entry_env,
            current_fn,
            ctx,
            extra_binders,
            path_hyps,
            out,
        ),
        VerificationExpressionKind::Enum { fields, .. }
        | VerificationExpressionKind::Tuple(fields)
        | VerificationExpressionKind::Array {
            elements: fields, ..
        } => {
            for f in fields {
                collect_body_obligations(
                    f,
                    env,
                    entry_env,
                    current_fn,
                    ctx,
                    extra_binders,
                    path_hyps,
                    out,
                )?;
            }
            Ok(())
        }
        VerificationExpressionKind::Index { base, index, .. } => {
            collect_body_obligations(
                base,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )?;
            collect_body_obligations(
                index,
                env,
                entry_env,
                current_fn,
                ctx,
                extra_binders,
                path_hyps,
                out,
            )
        }
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::Try { .. }
        | VerificationExpressionKind::FunctionReference { .. }
        | VerificationExpressionKind::Forall { .. }
        | VerificationExpressionKind::Unsupported { .. } => Ok(()),
    }
}

fn emit_theorem(
    out: &mut String,
    thm_name: &str,
    sig: &str,
    hyps: &[String],
    goal: &str,
    unfold_defs: &[String],
) {
    let mut hyp_decls = String::new();
    for (h_idx, h) in hyps.iter().enumerate() {
        let _ = write!(hyp_decls, " (h_{h_idx} : {h})");
    }
    let unfold_step = match unfold_defs.is_empty() {
        true => String::new(),
        false => format!("  try simp only [{}] at *\n", unfold_defs.join(", ")),
    };
    let _ = writeln!(
        out,
        "theorem {thm_name}{sig}{hyp_decls} : {goal} := by\n  intros\n{unfold_step}  try simp (discharger := omega) only [Int.tdiv_eq_ediv_of_nonneg] at *\n  all_goals first\n  | omega\n  | grind\n  | simp_all\n  | (split <;> all_goals first | omega | grind | simp_all | (split <;> all_goals first | omega | grind | simp_all))\n"
    );
}

fn record_theorem(
    ctx: &mut ExportCtx<'_>,
    thm_name: &str,
    obligation_kind: &'static str,
    source_item: &str,
    span: Span,
) {
    let full = format!("BuriModel.{thm_name}");
    ctx.theorems.push(full.clone());
    ctx.manifest.theorems.push(LeanManifestTheorem {
        name: full,
        obligation_kind,
        source_item: source_item.to_string(),
        span_start: span.start,
        span_end: span.end,
    });
}

fn emit_match_arms(
    scr_var: &str,
    arms: &[VerificationMatchArm],
    env: &HashMap<VariableId, String>,
    entry_env: Option<&HashMap<VariableId, String>>,
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    let has_guard = arms.iter().any(|a| a.guard.is_some());
    match has_guard {
        false => {
            let mut parts = Vec::with_capacity(arms.len());
            for arm in arms {
                let mut arm_env = env.clone();
                let pat = emit_pattern(&arm.pattern, &mut arm_env, ctx)?;
                let body = emit_expr(&arm.body, &arm_env, entry_env, ctx)?;
                parts.push(format!("| {pat} => {body}"));
            }
            Ok(format!("(match {scr_var} with {})", parts.join(" ")))
        }
        true => match arms.split_first() {
            Some((first, rest)) => {
                let mut arm_env = env.clone();
                let pat = emit_pattern(&first.pattern, &mut arm_env, ctx)?;
                let body = emit_expr(&first.body, &arm_env, entry_env, ctx)?;
                match (&first.guard, rest.is_empty()) {
                    (Some(g), false) => {
                        let gprop = emit_prop(g, &arm_env, entry_env, ctx)?;
                        let fallback = emit_match_arms(scr_var, rest, env, entry_env, ctx)?;
                        Ok(format!(
                            "(match {scr_var} with | {pat} => (if {gprop} then {body} else {fallback}) | _ => {fallback})"
                        ))
                    }
                    (Some(_), true) => {
                        Err("guarded final match arm without fallback unsupported in Lean 4 export")
                    }
                    (None, false) => {
                        let fallback = emit_match_arms(scr_var, rest, env, entry_env, ctx)?;
                        Ok(format!(
                            "(match {scr_var} with | {pat} => {body} | _ => {fallback})"
                        ))
                    }
                    (None, true) => Ok(format!("(match {scr_var} with | {pat} => {body})")),
                }
            }
            None => Err("empty match unsupported in Lean 4 export"),
        },
    }
}

fn emit_expr(
    expr: &VerificationExpression,
    env: &HashMap<VariableId, String>,
    entry_env: Option<&HashMap<VariableId, String>>,
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    match &expr.kind {
        VerificationExpressionKind::Literal(lit) => match lit {
            VerificationLiteral::Integer {
                magnitude,
                negative,
                ..
            } => match *negative {
                true => Ok(format!("(-({magnitude} : Int))")),
                false => Ok(format!("({magnitude} : Int)")),
            },
            VerificationLiteral::Boolean(b) => Ok(match b {
                true => "true",
                false => "false",
            }
            .to_string()),
            VerificationLiteral::Unit => Ok("()".to_string()),
            VerificationLiteral::Character(c) => Ok(format!("(Char.ofNat {})", *c as u32)),
            VerificationLiteral::String(s) => Ok(escape_lean_string(s)),
            VerificationLiteral::Float(f) => Ok(format!("(BuriFloat.mk {})", f.to_bits())),
        },
        VerificationExpressionKind::Variable(v) => env
            .get(v)
            .cloned()
            .ok_or("unbound variable in Lean 4 export"),
        VerificationExpressionKind::Constant(const_id) => ctx
            .names
            .constants
            .get(const_id)
            .cloned()
            .ok_or("unknown constant in Lean 4 export"),
        VerificationExpressionKind::Old(inner) => {
            let old_env = entry_env.ok_or("`old(...)` outside postcondition")?;
            emit_expr(inner, old_env, Some(old_env), ctx)
        }
        VerificationExpressionKind::Let {
            pattern,
            value,
            body,
        } => {
            let val = emit_expr(value, env, entry_env, ctx)?;
            let mut next_env = env.clone();
            let pat = emit_pattern(pattern, &mut next_env, ctx)?;
            let b = emit_expr(body, &next_env, entry_env, ctx)?;
            Ok(format!("(let {pat} := {val}; {b})"))
        }
        VerificationExpressionKind::Unary { operator, operand } => {
            let op = emit_expr(operand, env, entry_env, ctx)?;
            match operator {
                VerificationUnaryOperator::Negate => match expr.type_ {
                    VerificationType::Primitive(Prim::F32 | Prim::F64) => {
                        Err("floating-point negation unsupported in Lean 4 export")
                    }
                    VerificationType::Primitive(_)
                    | VerificationType::Parameter(_)
                    | VerificationType::Tuple(_)
                    | VerificationType::Array(_)
                    | VerificationType::Constructed { .. }
                    | VerificationType::Function { .. }
                    | VerificationType::Context { .. }
                    | VerificationType::Unit
                    | VerificationType::SelfType
                    | VerificationType::Unknown => Ok(format!("(-{op})")),
                },
                VerificationUnaryOperator::LogicalNot => Ok(format!("(!{op})")),
                VerificationUnaryOperator::BitwiseNot => {
                    Err("bitwise not unsupported in Lean 4 export")
                }
            }
        }
        VerificationExpressionKind::Primitive {
            operator,
            primitive,
            arguments,
        } => {
            match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                (false, 2) => {}
                _ => return Err("float or non-binary primitive unsupported in Lean 4 export"),
            }
            let l = emit_expr(&arguments[0], env, entry_env, ctx)?;
            let r = emit_expr(&arguments[1], env, entry_env, ctx)?;
            match operator {
                VerificationPrimitiveOperator::Add => Ok(format!("({l} + {r})")),
                VerificationPrimitiveOperator::Subtract => Ok(format!("({l} - {r})")),
                VerificationPrimitiveOperator::Multiply => Ok(format!("({l} * {r})")),
                VerificationPrimitiveOperator::Divide => Ok(format!("(Int.tdiv {l} {r})")),
                VerificationPrimitiveOperator::Remainder => Ok(format!("(Int.tmod {l} {r})")),
                VerificationPrimitiveOperator::StructuralEqual => Ok(format!("({l} == {r})")),
                VerificationPrimitiveOperator::StructuralNotEqual => Ok(format!("({l} != {r})")),
                VerificationPrimitiveOperator::LessThan => Ok(format!("(decide ({l} < {r}))")),
                VerificationPrimitiveOperator::LessThanOrEqual => {
                    Ok(format!("(decide ({l} ≤ {r}))"))
                }
                VerificationPrimitiveOperator::GreaterThan => Ok(format!("(decide ({l} > {r}))")),
                VerificationPrimitiveOperator::GreaterThanOrEqual => {
                    Ok(format!("(decide ({l} ≥ {r}))"))
                }
                VerificationPrimitiveOperator::FloatEqual => Ok(format!("(buri_float_eq {l} {r})")),
                VerificationPrimitiveOperator::FloatNotEqual => {
                    Ok(format!("(!(buri_float_eq {l} {r}))"))
                }
                VerificationPrimitiveOperator::BitwiseAnd
                | VerificationPrimitiveOperator::BitwiseOr
                | VerificationPrimitiveOperator::BitwiseXor => {
                    Err("bitwise operator unsupported in Lean 4 export")
                }
            }
        }
        VerificationExpressionKind::And { left, right } => {
            let l = emit_expr(left, env, entry_env, ctx)?;
            let r = emit_expr(right, env, entry_env, ctx)?;
            Ok(format!("({l} && {r})"))
        }
        VerificationExpressionKind::Or { left, right } => {
            let l = emit_expr(left, env, entry_env, ctx)?;
            let r = emit_expr(right, env, entry_env, ctx)?;
            Ok(format!("({l} || {r})"))
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            let c = emit_prop(condition, env, entry_env, ctx)?;
            let t = emit_expr(then_branch, env, entry_env, ctx)?;
            let e = emit_expr(else_branch, env, entry_env, ctx)?;
            Ok(format!("(if {c} then {t} else {e})"))
        }
        VerificationExpressionKind::Struct {
            constructor,
            fields,
            ..
        } => {
            let sname = struct_name(*constructor, ctx)?;
            let mut vals = Vec::with_capacity(fields.len());
            for f in fields {
                vals.push(emit_expr(f, env, entry_env, ctx)?);
            }
            match vals.is_empty() {
                true => Ok(format!("({sname}.mk)")),
                false => Ok(format!("({sname}.mk {})", vals.join(" "))),
            }
        }
        VerificationExpressionKind::Field { base, field_index } => {
            let b = emit_expr(base, env, entry_env, ctx)?;
            Ok(format!("({b}.f_{})", field_index.index()))
        }
        VerificationExpressionKind::Enum {
            constructor,
            variant_tag,
            fields,
            ..
        } => {
            let e = ctx
                .program
                .enums
                .get(constructor)
                .ok_or("unknown enum in Lean 4 export")?;
            let mut vals = Vec::with_capacity(fields.len());
            for f in fields {
                vals.push(emit_expr(f, env, entry_env, ctx)?);
            }
            match is_builtin_option(e) {
                true => match variant_tag.index() {
                    0 => Ok(format!(
                        "(Option.some {})",
                        vals.first().ok_or("missing Option.Some payload")?
                    )),
                    _ => Ok("Option.none".to_string()),
                },
                false => {
                    let ename = ctx
                        .names
                        .enums
                        .get(constructor)
                        .cloned()
                        .unwrap_or_else(|| sanitize_ident(&e.name));
                    let vname = e
                        .variants
                        .get(variant_tag.index())
                        .map(|v| format!("v_{}_{}", variant_tag.index(), sanitize_raw(&v.name)))
                        .ok_or("unknown enum variant in Lean 4 export")?;
                    match vals.is_empty() {
                        true => Ok(format!("{ename}.{vname}")),
                        false => Ok(format!("({ename}.{vname} {})", vals.join(" "))),
                    }
                }
            }
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            let scr = emit_expr(scrutinee, env, entry_env, ctx)?;
            let scr_var = format!("m_scr_{}", expr.span.start);
            let body = emit_match_arms(&scr_var, arms, env, entry_env, ctx)?;
            Ok(format!("(let {scr_var} := {scr}; {body})"))
        }
        VerificationExpressionKind::Tuple(elems) => match elems.is_empty() {
            true => Ok("()".to_string()),
            false => {
                let mut parts = Vec::with_capacity(elems.len());
                for e in elems {
                    parts.push(emit_expr(e, env, entry_env, ctx)?);
                }
                Ok(format!("({})", parts.join(", ")))
            }
        },
        VerificationExpressionKind::TupleIndex {
            base,
            element_index,
        } => {
            let b = emit_expr(base, env, entry_env, ctx)?;
            let tuple_len = match &base.type_ {
                VerificationType::Tuple(elems) => elems.len(),
                VerificationType::Primitive(_)
                | VerificationType::Parameter(_)
                | VerificationType::Array(_)
                | VerificationType::Constructed { .. }
                | VerificationType::Function { .. }
                | VerificationType::Context { .. }
                | VerificationType::Unit
                | VerificationType::SelfType
                | VerificationType::Unknown => 2,
            };
            Ok(tuple_proj_expr(&b, *element_index, tuple_len))
        }
        VerificationExpressionKind::Array { elements, .. } => {
            let mut parts = Vec::with_capacity(elements.len());
            for e in elements {
                parts.push(emit_expr(e, env, entry_env, ctx)?);
            }
            Ok(format!("[{}]", parts.join(", ")))
        }
        VerificationExpressionKind::Lambda {
            parameters, body, ..
        } => {
            let mut next_env = env.clone();
            let mut pnames = Vec::with_capacity(parameters.len());
            for &pvar in parameters {
                let pname = format!("lp_{}", pvar.0);
                next_env.insert(pvar, pname.clone());
                pnames.push(pname);
            }
            let b = emit_expr(body, &next_env, entry_env, ctx)?;
            match pnames.is_empty() {
                true => Ok(format!("(fun () => {b})")),
                false => Ok(format!("(fun {} => {b})", pnames.join(" "))),
            }
        }
        VerificationExpressionKind::FunctionReference { function, .. } => ctx
            .names
            .functions
            .get(function)
            .cloned()
            .ok_or("unknown function reference in Lean 4 export"),
        VerificationExpressionKind::Call { callee, arguments } => match callee {
            VerificationCallee::Direct { function, .. } => {
                let fname = ctx
                    .names
                    .functions
                    .get(function)
                    .cloned()
                    .ok_or("unknown callee in Lean 4 export")?;
                let mut args = Vec::with_capacity(arguments.len());
                for a in arguments {
                    args.push(emit_expr(a, env, entry_env, ctx)?);
                }
                match args.is_empty() {
                    true => Ok(fname),
                    false => Ok(format!("({fname} {})", args.join(" "))),
                }
            }
            VerificationCallee::Known { operation, .. } => {
                emit_known_call(operation, arguments, env, entry_env, ctx)
            }
            VerificationCallee::Trait {
                structural_equality: true,
                ..
            } => match arguments.as_slice() {
                [l_e, r_e] => {
                    let l = emit_expr(l_e, env, entry_env, ctx)?;
                    let r = emit_expr(r_e, env, entry_env, ctx)?;
                    Ok(format!("({l} == {r})"))
                }
                _ => Err("unsupported trait call arity in Lean 4 export"),
            },
            VerificationCallee::Trait {
                structural_equality: false,
                reflexive_equality: true,
                ..
            } => match arguments.as_slice() {
                [l_e, r_e] => {
                    let l = emit_expr(l_e, env, entry_env, ctx)?;
                    let r = emit_expr(r_e, env, entry_env, ctx)?;
                    Ok(format!("(BuriEq.beq {l} {r})"))
                }
                _ => Err("unsupported trait call arity in Lean 4 export"),
            },
            VerificationCallee::RefinementProject => match &ctx.refinement_proj {
                Some(pn) => {
                    let mut args = Vec::with_capacity(arguments.len());
                    for a in arguments {
                        args.push(emit_expr(a, env, entry_env, ctx)?);
                    }
                    Ok(format!("({pn} {})", args.join(" ")))
                }
                None => Err("refinement project call outside refinement in Lean 4 export"),
            },
            VerificationCallee::Trait { .. } | VerificationCallee::Opaque { .. } => {
                Err("opaque/trait call unsupported in Lean 4 export")
            }
        },
        VerificationExpressionKind::Index { base, index, .. } => {
            let xs = emit_expr(base, env, entry_env, ctx)?;
            let idx = emit_expr(index, env, entry_env, ctx)?;
            Ok(format!(
                "(if 0 ≤ {idx} then ({xs})[({idx}).toNat]? else none)"
            ))
        }
        VerificationExpressionKind::Try { .. }
        | VerificationExpressionKind::Forall { .. }
        | VerificationExpressionKind::Unsupported { .. } => {
            Err("expression form unsupported in Lean 4 export")
        }
    }
}

fn emit_known_call(
    operation: &KnownOperation,
    arguments: &[VerificationExpression],
    env: &HashMap<VariableId, String>,
    entry_env: Option<&HashMap<VariableId, String>>,
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    match operation {
        KnownOperation::List(op) => match op {
            ListOperation::Length => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs}).length : Int)"))
            }
            ListOperation::IsEmpty => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs}).isEmpty)"))
            }
            ListOperation::Push => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let item = emit_expr(
                    arguments.last().ok_or("missing push item")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("({xs} ++ [{item}])"))
            }
            ListOperation::PushFront => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let item = emit_expr(
                    arguments.last().ok_or("missing pushFront item")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("({item} :: {xs})"))
            }
            ListOperation::Concat => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing lhs list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let ys = emit_expr(
                    arguments.last().ok_or("missing rhs list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("({xs} ++ {ys})"))
            }
            ListOperation::Reverse => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs}).reverse)"))
            }
            ListOperation::Take => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let n = emit_expr(
                    arguments.last().ok_or("missing take count")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs}).take ({n}).toNat)"))
            }
            ListOperation::Drop => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let n = emit_expr(
                    arguments.last().ok_or("missing drop count")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs}).drop ({n}).toNat)"))
            }
            ListOperation::Get => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing list arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let i = emit_expr(
                    arguments.get(1).ok_or("missing get index")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs})[({i}).toNat]?)"))
            }
            ListOperation::Fold => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing fold list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let step = emit_expr(
                    arguments.get(1).ok_or("missing fold step")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let init = emit_expr(
                    arguments.get(2).ok_or("missing fold init")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_fold {xs} {step} {init})"))
            }
            ListOperation::Filter => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing filter list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let keep = emit_expr(
                    arguments.last().ok_or("missing filter pred")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_filter {xs} {keep})"))
            }
            ListOperation::Map => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing map list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let f = emit_expr(
                    arguments.last().ok_or("missing map fn")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_map {xs} {f})"))
            }
            ListOperation::At => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing at list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let idx = emit_expr(
                    arguments.get(1).ok_or("missing at index")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({xs})[({idx}).toNat]!)"))
            }
            ListOperation::Slice => {
                let xs = emit_expr(
                    arguments.first().ok_or("missing slice list")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let lo = emit_expr(
                    arguments.get(1).ok_or("missing slice start")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let hi = emit_expr(
                    arguments.get(2).ok_or("missing slice end")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_list_slice {xs} {lo} {hi})"))
            }
            ListOperation::FoldCtx | ListOperation::FilterCtx | ListOperation::MapCtx => {
                Err("context-threading list combinators unsupported in Lean 4 expression position")
            }
        },
        KnownOperation::String(op) => match op {
            StringOperation::Length => {
                let s = emit_expr(
                    arguments.first().ok_or("missing str arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({s}).length : Int)"))
            }
            StringOperation::IsEmpty => {
                let s = emit_expr(
                    arguments.first().ok_or("missing str arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({s}).isEmpty)"))
            }
        },
        KnownOperation::Option(op) => match op {
            OptionOperation::IsSome => {
                let o = emit_expr(
                    arguments.first().ok_or("missing option arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({o}).isSome)"))
            }
            OptionOperation::IsNone => {
                let o = emit_expr(
                    arguments.first().ok_or("missing option arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({o}).isNone)"))
            }
            OptionOperation::WithDefault => {
                let o = emit_expr(
                    arguments.first().ok_or("missing option arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let d = emit_expr(
                    arguments.get(1).ok_or("missing default arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({o}).getD {d})"))
            }
        },
        KnownOperation::Map(op) => match op {
            MapOperation::Empty => Ok("buri_prelude_map_empty".to_string()),
            MapOperation::Get => {
                let m = emit_expr(
                    arguments.first().ok_or("missing map arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let k = emit_expr(
                    arguments.last().ok_or("missing key arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_map_get {m} {k})"))
            }
            MapOperation::Has => {
                let m = emit_expr(
                    arguments.first().ok_or("missing map arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let k = emit_expr(
                    arguments.last().ok_or("missing key arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_map_has {m} {k})"))
            }
            MapOperation::Insert { .. } => {
                let m = emit_expr(
                    arguments.first().ok_or("missing map arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let k = emit_expr(
                    arguments
                        .get(arguments.len().saturating_sub(2))
                        .ok_or("missing key arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let v = emit_expr(
                    arguments.last().ok_or("missing val arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_map_insert {m} {k} {v})"))
            }
            MapOperation::Remove { .. } => {
                let m = emit_expr(
                    arguments.first().ok_or("missing map arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let k = emit_expr(
                    arguments.last().ok_or("missing key arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_map_remove {m} {k})"))
            }
            MapOperation::Length => {
                let m = emit_expr(
                    arguments.first().ok_or("missing map arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_map_len {m})"))
            }
            MapOperation::IsEmpty => {
                let m = emit_expr(
                    arguments.first().ok_or("missing map arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({m}).isEmpty)"))
            }
        },
        KnownOperation::Set(op) => match op {
            SetOperation::Empty => Ok("buri_prelude_set_empty".to_string()),
            SetOperation::Has => {
                let s = emit_expr(
                    arguments.first().ok_or("missing set arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let x = emit_expr(
                    arguments.last().ok_or("missing elem arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_has {s} {x})"))
            }
            SetOperation::Insert => {
                let s = emit_expr(
                    arguments.first().ok_or("missing set arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let x = emit_expr(
                    arguments.last().ok_or("missing elem arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_insert {s} {x})"))
            }
            SetOperation::Remove => {
                let s = emit_expr(
                    arguments.first().ok_or("missing set arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let x = emit_expr(
                    arguments.last().ok_or("missing elem arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_remove {s} {x})"))
            }
            SetOperation::Union => {
                let a = emit_expr(
                    arguments.first().ok_or("missing set lhs")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let b = emit_expr(
                    arguments.last().ok_or("missing set rhs")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_union {a} {b})"))
            }
            SetOperation::Intersect => {
                let a = emit_expr(
                    arguments.first().ok_or("missing set lhs")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let b = emit_expr(
                    arguments.last().ok_or("missing set rhs")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_intersect {a} {b})"))
            }
            SetOperation::Difference => {
                let a = emit_expr(
                    arguments.first().ok_or("missing set lhs")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                let b = emit_expr(
                    arguments.last().ok_or("missing set rhs")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_diff {a} {b})"))
            }
            SetOperation::Length => {
                let s = emit_expr(
                    arguments.first().ok_or("missing set arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(buri_prelude_set_len {s})"))
            }
            SetOperation::IsEmpty => {
                let s = emit_expr(
                    arguments.first().ok_or("missing set arg")?,
                    env,
                    entry_env,
                    ctx,
                )?;
                Ok(format!("(({s}).isEmpty)"))
            }
        },
        KnownOperation::Result(ResultOperation::IsOk | ResultOperation::IsErr)
        | KnownOperation::Path(_)
        | KnownOperation::FileSystem(_) => Err("stdlib operation unsupported in Lean 4 export"),
    }
}

fn bind_pattern_typed(
    pat: &VerificationPattern,
    env: &mut HashMap<VariableId, String>,
    binders: &mut Vec<(String, String)>,
    ctx: &ExportCtx<'_>,
) -> Result<(), &'static str> {
    match &pat.kind {
        VerificationPatternKind::Bind {
            variable,
            subpattern,
        } => {
            let name = format!("pv_{}", variable.0);
            let lty = lean_type(&pat.type_, ctx)?;
            binders.push((name.clone(), lty));
            env.insert(*variable, name);
            match subpattern {
                Some(sub) => bind_pattern_typed(sub, env, binders, ctx),
                None => Ok(()),
            }
        }
        VerificationPatternKind::Tuple(ps) => {
            for p in ps {
                bind_pattern_typed(p, env, binders, ctx)?;
            }
            Ok(())
        }
        VerificationPatternKind::Struct { fields, .. }
        | VerificationPatternKind::Variant { fields, .. } => {
            for f in fields {
                bind_pattern_typed(&f.pattern, env, binders, ctx)?;
            }
            Ok(())
        }
        VerificationPatternKind::Wildcard
        | VerificationPatternKind::Literal(_)
        | VerificationPatternKind::Array { .. }
        | VerificationPatternKind::Or(_)
        | VerificationPatternKind::Unsupported { .. } => Ok(()),
    }
}

fn emit_pattern_as_expr(
    pat: &VerificationPattern,
    env: &HashMap<VariableId, String>,
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    match &pat.kind {
        VerificationPatternKind::Bind { variable, .. } => {
            env.get(variable).cloned().ok_or("unbound pattern variable")
        }
        VerificationPatternKind::Literal(lit) => match lit {
            VerificationLiteral::Integer {
                magnitude,
                negative,
                ..
            } => match *negative {
                true => Ok(format!("(-({magnitude} : Int))")),
                false => Ok(format!("({magnitude} : Int)")),
            },
            VerificationLiteral::Boolean(b) => Ok(match b {
                true => "true",
                false => "false",
            }
            .to_string()),
            VerificationLiteral::Unit => Ok("()".to_string()),
            VerificationLiteral::String(s) => Ok(escape_lean_string(s)),
            VerificationLiteral::Character(_) | VerificationLiteral::Float(_) => {
                Err("char/float pattern expr unsupported")
            }
        },
        VerificationPatternKind::Tuple(ps) => {
            let mut parts = Vec::with_capacity(ps.len());
            for p in ps {
                parts.push(emit_pattern_as_expr(p, env, ctx)?);
            }
            Ok(format!("({})", parts.join(", ")))
        }
        VerificationPatternKind::Variant {
            constructor,
            variant_tag,
            fields,
        } => {
            let e = ctx
                .program
                .enums
                .get(constructor)
                .ok_or("unknown enum in pattern expr")?;
            let variant_arity = e
                .variants
                .get(variant_tag.index())
                .map(|v| v.field_types.len())
                .ok_or("unknown variant in pattern expr")?;
            let mut by_idx = BTreeMap::new();
            for f in fields {
                by_idx.insert(
                    f.field_index.index(),
                    emit_pattern_as_expr(&f.pattern, env, ctx)?,
                );
            }
            match by_idx.len() == variant_arity {
                true => {}
                false => return Err("partial variant pattern cannot form expr equality"),
            }
            let fparts: Vec<String> = by_idx.into_values().collect();
            match is_builtin_option(e) {
                true => match variant_tag.index() {
                    0 => Ok(format!(
                        "(Option.some {})",
                        fparts.first().ok_or("missing Option.Some")?
                    )),
                    _ => Ok("Option.none".to_string()),
                },
                false => {
                    let ename = ctx
                        .names
                        .enums
                        .get(constructor)
                        .cloned()
                        .unwrap_or_else(|| sanitize_ident(&e.name));
                    let vname = e
                        .variants
                        .get(variant_tag.index())
                        .map(|v| format!("v_{}_{}", variant_tag.index(), sanitize_raw(&v.name)))
                        .ok_or("unknown enum variant")?;
                    match fparts.is_empty() {
                        true => Ok(format!("{ename}.{vname}")),
                        false => Ok(format!("({ename}.{vname} {})", fparts.join(" "))),
                    }
                }
            }
        }
        VerificationPatternKind::Wildcard
        | VerificationPatternKind::Struct { .. }
        | VerificationPatternKind::Array { .. }
        | VerificationPatternKind::Or(_)
        | VerificationPatternKind::Unsupported { .. } => Err("non-equality pattern form"),
    }
}

fn emit_pattern(
    pat: &VerificationPattern,
    env: &mut HashMap<VariableId, String>,
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    match &pat.kind {
        VerificationPatternKind::Wildcard => Ok("_".to_string()),
        VerificationPatternKind::Bind {
            variable,
            subpattern,
        } => {
            let name = format!("pv_{}", variable.0);
            env.insert(*variable, name.clone());
            match subpattern {
                Some(sub) => {
                    let inner = emit_pattern(sub, env, ctx)?;
                    Ok(format!("({name}@{inner})"))
                }
                None => Ok(name),
            }
        }
        VerificationPatternKind::Literal(lit) => match lit {
            VerificationLiteral::Integer {
                magnitude,
                negative,
                ..
            } => match *negative {
                true => Ok(format!("-{magnitude}")),
                false => Ok(format!("{magnitude}")),
            },
            VerificationLiteral::Boolean(b) => Ok(match b {
                true => "true",
                false => "false",
            }
            .to_string()),
            VerificationLiteral::Unit => Ok("()".to_string()),
            VerificationLiteral::String(s) => Ok(escape_lean_string(s)),
            VerificationLiteral::Character(_) | VerificationLiteral::Float(_) => {
                Err("char/float pattern unsupported in Lean 4 export")
            }
        },
        VerificationPatternKind::Tuple(ps) => {
            let mut parts = Vec::with_capacity(ps.len());
            for p in ps {
                parts.push(emit_pattern(p, env, ctx)?);
            }
            Ok(format!("({})", parts.join(", ")))
        }
        VerificationPatternKind::Variant {
            constructor,
            variant_tag,
            fields,
        } => {
            let e = ctx
                .program
                .enums
                .get(constructor)
                .ok_or("unknown enum in pattern")?;
            let variant_arity = e
                .variants
                .get(variant_tag.index())
                .map(|v| v.field_types.len())
                .ok_or("unknown enum variant in pattern")?;
            let mut by_idx: BTreeMap<usize, String> = BTreeMap::new();
            for f in fields {
                by_idx.insert(f.field_index.index(), emit_pattern(&f.pattern, env, ctx)?);
            }
            let mut fparts = Vec::with_capacity(variant_arity);
            for idx in 0..variant_arity {
                fparts.push(by_idx.remove(&idx).unwrap_or_else(|| "_".to_string()));
            }
            match is_builtin_option(e) {
                true => match variant_tag.index() {
                    0 => Ok(format!(
                        "(Option.some {})",
                        fparts.first().ok_or("missing Option.Some pattern")?
                    )),
                    _ => Ok("Option.none".to_string()),
                },
                false => {
                    let ename = ctx
                        .names
                        .enums
                        .get(constructor)
                        .cloned()
                        .unwrap_or_else(|| sanitize_ident(&e.name));
                    let vname = e
                        .variants
                        .get(variant_tag.index())
                        .map(|v| format!("v_{}_{}", variant_tag.index(), sanitize_raw(&v.name)))
                        .ok_or("unknown enum variant in pattern")?;
                    match fparts.is_empty() {
                        true => Ok(format!("{ename}.{vname}")),
                        false => Ok(format!("({ename}.{vname} {})", fparts.join(" "))),
                    }
                }
            }
        }
        VerificationPatternKind::Struct {
            constructor,
            fields,
        } => {
            let s = ctx
                .program
                .structs
                .get(constructor)
                .ok_or("unknown struct in pattern")?;
            let sname = ctx
                .names
                .structs
                .get(constructor)
                .cloned()
                .unwrap_or_else(|| sanitize_ident(&s.name));
            let mut by_idx: BTreeMap<usize, String> = BTreeMap::new();
            for f in fields {
                by_idx.insert(f.field_index.index(), emit_pattern(&f.pattern, env, ctx)?);
            }
            let mut ordered = Vec::with_capacity(s.field_types.len());
            for idx in 0..s.field_types.len() {
                ordered.push(by_idx.remove(&idx).unwrap_or_else(|| "_".to_string()));
            }
            Ok(format!("({sname}.mk {})", ordered.join(" ")))
        }
        VerificationPatternKind::Array { .. }
        | VerificationPatternKind::Or(_)
        | VerificationPatternKind::Unsupported { .. } => {
            Err("array/or/unsupported pattern in Lean 4 export")
        }
    }
}

fn emit_prop(
    expr: &VerificationExpression,
    env: &HashMap<VariableId, String>,
    entry_env: Option<&HashMap<VariableId, String>>,
    ctx: &ExportCtx<'_>,
) -> Result<String, &'static str> {
    match &expr.kind {
        VerificationExpressionKind::Literal(VerificationLiteral::Boolean(true)) => {
            Ok("True".to_string())
        }
        VerificationExpressionKind::Literal(VerificationLiteral::Boolean(false)) => {
            Ok("False".to_string())
        }
        VerificationExpressionKind::And { left, right } => {
            let l = emit_prop(left, env, entry_env, ctx)?;
            let r = emit_prop(right, env, entry_env, ctx)?;
            Ok(format!("({l} ∧ {r})"))
        }
        VerificationExpressionKind::Or { left, right } => {
            let l = emit_prop(left, env, entry_env, ctx)?;
            let r = emit_prop(right, env, entry_env, ctx)?;
            Ok(format!("({l} ∨ {r})"))
        }
        VerificationExpressionKind::Unary {
            operator: VerificationUnaryOperator::LogicalNot,
            operand,
        } => {
            let p = emit_prop(operand, env, entry_env, ctx)?;
            Ok(format!("(¬ {p})"))
        }
        VerificationExpressionKind::Old(inner) => {
            let old_env = entry_env.ok_or("`old(...)` outside postcondition")?;
            emit_prop(inner, old_env, Some(old_env), ctx)
        }
        VerificationExpressionKind::Forall {
            variable,
            variable_type,
            condition,
            body,
        } => {
            let vty = lean_type(variable_type, ctx)?;
            let vname = format!("q_{}", variable.0);
            let mut next_env = env.clone();
            next_env.insert(*variable, vname.clone());
            let b = emit_prop(body, &next_env, entry_env, ctx)?;
            let width_guard = type_value_invariant(variable_type, &vname, ctx, 0);
            let cond_prop = match condition {
                Some(cond) => Some(emit_prop(cond, &next_env, entry_env, ctx)?),
                None => None,
            };
            let full_guard = match (width_guard, cond_prop) {
                (Some(w), Some(c)) => Some(format!("({w} ∧ {c})")),
                (Some(w), None) => Some(w),
                (None, Some(c)) => Some(c),
                (None, None) => None,
            };
            match full_guard {
                Some(g) => Ok(format!("(∀ ({vname} : {vty}), {g} → {b})")),
                None => Ok(format!("(∀ ({vname} : {vty}), {b})")),
            }
        }
        VerificationExpressionKind::Primitive {
            operator,
            primitive,
            arguments,
        } => {
            match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                (false, 2) => {}
                _ => return Err("proposition form unsupported in Lean 4 export"),
            }
            let l = emit_expr(&arguments[0], env, entry_env, ctx)?;
            let r = emit_expr(&arguments[1], env, entry_env, ctx)?;
            let sym = match operator {
                VerificationPrimitiveOperator::StructuralEqual => "=",
                VerificationPrimitiveOperator::StructuralNotEqual => "≠",
                VerificationPrimitiveOperator::LessThan => "<",
                VerificationPrimitiveOperator::LessThanOrEqual => "≤",
                VerificationPrimitiveOperator::GreaterThan => ">",
                VerificationPrimitiveOperator::GreaterThanOrEqual => "≥",
                VerificationPrimitiveOperator::FloatEqual => {
                    return Ok(format!("(buri_float_eq {l} {r} = true)"));
                }
                VerificationPrimitiveOperator::FloatNotEqual => {
                    return Ok(format!("(buri_float_eq {l} {r} = false)"));
                }
                VerificationPrimitiveOperator::Add
                | VerificationPrimitiveOperator::Subtract
                | VerificationPrimitiveOperator::Multiply
                | VerificationPrimitiveOperator::Divide
                | VerificationPrimitiveOperator::Remainder
                | VerificationPrimitiveOperator::BitwiseAnd
                | VerificationPrimitiveOperator::BitwiseOr
                | VerificationPrimitiveOperator::BitwiseXor => {
                    return Err("non-relational operator in proposition");
                }
            };
            Ok(format!("({l} {sym} {r})"))
        }
        VerificationExpressionKind::Call {
            callee:
                VerificationCallee::Trait {
                    structural_equality: true,
                    ..
                },
            arguments,
        } => match arguments.as_slice() {
            [l_e, r_e] => {
                let l = emit_expr(l_e, env, entry_env, ctx)?;
                let r = emit_expr(r_e, env, entry_env, ctx)?;
                Ok(format!("({l} = {r})"))
            }
            _ => Err("unsupported equality arity in proposition"),
        },
        VerificationExpressionKind::Call {
            callee:
                VerificationCallee::Trait {
                    structural_equality: false,
                    reflexive_equality: true,
                    ..
                },
            arguments,
        } => match arguments.as_slice() {
            [l_e, r_e] => {
                let l = emit_expr(l_e, env, entry_env, ctx)?;
                let r = emit_expr(r_e, env, entry_env, ctx)?;
                Ok(format!("(BuriEq.beq {l} {r} = true)"))
            }
            _ => Err("unsupported equality arity in proposition"),
        },
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::Let { .. }
        | VerificationExpressionKind::If { .. }
        | VerificationExpressionKind::Match { .. }
        | VerificationExpressionKind::Try { .. }
        | VerificationExpressionKind::Unary { .. }
        | VerificationExpressionKind::Struct { .. }
        | VerificationExpressionKind::Field { .. }
        | VerificationExpressionKind::Enum { .. }
        | VerificationExpressionKind::Tuple(_)
        | VerificationExpressionKind::TupleIndex { .. }
        | VerificationExpressionKind::Array { .. }
        | VerificationExpressionKind::Index { .. }
        | VerificationExpressionKind::Call { .. }
        | VerificationExpressionKind::FunctionReference { .. }
        | VerificationExpressionKind::Lambda { .. }
        | VerificationExpressionKind::Unsupported { .. } => {
            let e = emit_expr(expr, env, entry_env, ctx)?;
            Ok(format!("({e} = true)"))
        }
    }
}

fn struct_name(con: TyConId, ctx: &ExportCtx<'_>) -> Result<String, &'static str> {
    ctx.names
        .structs
        .get(&con)
        .cloned()
        .ok_or("unknown struct in Lean 4 export")
}

fn record_omission(
    ctx: &mut ExportCtx<'_>,
    diagnostics: &mut Diagnostics,
    span: Span,
    item: &str,
    reason: &str,
) {
    ctx.manifest.omissions.push(LeanManifestOmission {
        item: item.to_string(),
        reason: reason.to_string(),
        span_start: span.start,
        span_end: span.end,
    });
    diagnostics.push(
        Diagnostic::error(span, format!("cannot export `{item}` to Lean 4: {reason}"))
            .with_code("verification-failed"),
    );
}

fn lean_default_for_type(ty: &VerificationType) -> &'static str {
    match ty {
        VerificationType::Primitive(p) => match p {
            Prim::Bool => "false",
            Prim::Char => "(Char.ofNat 0)",
            Prim::Str | Prim::Template => "\"\"",
            Prim::F32 | Prim::F64 => "(BuriFloat.mk 0)",
            Prim::I8
            | Prim::I16
            | Prim::I32
            | Prim::I64
            | Prim::I128
            | Prim::U8
            | Prim::U16
            | Prim::U32
            | Prim::U64
            | Prim::U128 => "(0 : Int)",
        },
        VerificationType::Unit | VerificationType::Context { .. } => "()",
        VerificationType::Array(_) => "[]",
        VerificationType::Parameter(_)
        | VerificationType::Tuple(_)
        | VerificationType::Constructed { .. }
        | VerificationType::Function { .. }
        | VerificationType::SelfType
        | VerificationType::Unknown => "default",
    }
}

fn escape_lean_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x00'..='\x1f' => {
                let _ = write!(out, "\\x{:02x}", ch as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x00'..='\x1f' => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn digest_str(s: &str) -> String {
    let mut hasher = buri_hash::build::sha256::Sha256::new();
    hasher.update(s.as_bytes());
    hasher.finish().chars().take(16).collect()
}

/// Build strict `Audit.lean` checking every theorem is a genuine theorem
/// (`ConstantInfo.thmInfo`) using only standard Lean 4 axioms, and failing closed
/// if the theorem list is empty (never allowing vacuous audits).
pub fn build_audit_lean_for_modules(extra_imports: &[String], theorems: &[String]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "import Lean");
    let _ = writeln!(out, "import BuriModel");
    for module in extra_imports {
        let _ = writeln!(out, "import {module}");
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "open Lean\n");
    let _ = writeln!(
        out,
        "private def allowedAxioms : List Name := [`propext, `Classical.choice, `Quot.sound]\n"
    );
    let _ = writeln!(
        out,
        "private def auditTheorem (n : Name) : MetaM Unit := do\n  let env ← getEnv\n  match env.find? n with\n  | none => throwError s!\"unknown guarantee declaration {{n}}\"\n  | some (ConstantInfo.thmInfo _) => pure ()\n  | some (ConstantInfo.axiomInfo _) => throwError s!\"guarantee {{n}} is an axiom, not a theorem\"\n  | some (ConstantInfo.defnInfo _) => throwError s!\"guarantee {{n}} is a definition, not a theorem\"\n  | some (ConstantInfo.opaqueInfo _) => throwError s!\"guarantee {{n}} is opaque, not a theorem\"\n  | some _ => throwError s!\"guarantee {{n}} is not a theorem\"\n  let axioms ← collectAxioms n\n  for ax in axioms do\n    if !allowedAxioms.contains ax then\n      throwError s!\"forbidden axiom {{ax}} used by {{n}}\"\n"
    );
    let _ = writeln!(out, "#eval show MetaM Unit from do");
    match theorems.is_empty() {
        true => {
            let _ = writeln!(
                out,
                "  throwError \"audit failed: no theorems to verify (vacuous audit rejected)\""
            );
        }
        false => {
            for thm in theorems {
                let _ = writeln!(out, "  auditTheorem `{thm}");
            }
        }
    }
    out
}

/// Build strict `Audit.lean` checking every exported theorem uses only standard axioms.
fn build_audit_lean(theorems: &[String]) -> String {
    build_audit_lean_for_modules(&[], theorems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lower::lower_program;

    #[test]
    fn lean_export_emits_model_manifest_and_strict_audit() {
        let checked = crate::lower::tests::check_source_for_tests(
            "fn inc(x: Int): Int
                requires (x >= 0 && x < 100)
                ensures (return == old(x) + 1)
            {
                x + 1
            }",
        );
        let program = lower_program(&checked);
        let mut diags = Diagnostics::new();
        let exported = export_program(&program, None, &mut diags);
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.items);
        assert!(exported.model_lean.contains("def buri_inc"));
        assert!(exported.model_lean.contains("theorem buri_inc_arith_0"));
        assert!(exported.model_lean.contains("theorem buri_inc_ensures_0"));
        assert!(exported.audit_lean.contains("allowedAxioms"));
        assert!(exported.audit_lean.contains("ConstantInfo.thmInfo"));
        assert!(exported
            .audit_lean
            .contains("auditTheorem `BuriModel.buri_inc_arith_0"));
        assert!(exported
            .audit_lean
            .contains("auditTheorem `BuriModel.buri_inc_ensures_0"));
        assert!(exported.manifest_json.contains(LEAN_MANIFEST_SCHEMA));
        assert!(exported
            .manifest_json
            .contains("\"obligation_kind\": \"arith_safety\""));
        assert!(exported
            .manifest_json
            .contains("\"obligation_kind\": \"ensures\""));
        assert!(exported.manifest.omissions.is_empty());
    }

    #[test]
    fn build_audit_lean_for_modules_rejects_empty_and_checks_theorem_kind() {
        let empty_audit = build_audit_lean_for_modules(&[], &[]);
        assert!(
            empty_audit.contains("vacuous audit rejected"),
            "empty theorem list must throwError in Audit.lean:\n{empty_audit}"
        );

        let audit = build_audit_lean_for_modules(
            &["Proof".to_string(), "Sub.Helper".to_string()],
            &["Probe.generated".to_string()],
        );
        assert!(audit.contains("import BuriModel\nimport Proof\nimport Sub.Helper\n"));
        assert!(audit.contains("ConstantInfo.thmInfo"));
        assert!(audit.contains("is an axiom, not a theorem"));
        assert!(audit.contains("is a definition, not a theorem"));
        assert!(audit.contains("auditTheorem `Probe.generated"));
    }

    #[test]
    fn lean_export_emits_div_safety_and_tdiv_normalization_tactic() {
        let checked = crate::lower::tests::check_source_for_tests(
            "export fn quorumSize(voters: Int): Int
                requires (voters >= 0)
                ensures positive (return >= 1)
            {
                if (voters / 2 < voters) { voters / 2 + 1 } else { 1 }
            }",
        );
        let program = lower_program(&checked);
        let mut diags = Diagnostics::new();
        let exported = export_program(&program, None, &mut diags);
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.items);
        assert!(exported.model_lean.contains("Int.tdiv_eq_ediv_of_nonneg"));
        assert!(
            exported
                .model_lean
                .contains("theorem buri_quorumSize_div_0"),
            "division must emit explicit div-by-zero & MIN/-1 safety theorem:\n{}",
            exported.model_lean
        );
        assert!(exported
            .manifest_json
            .contains("\"obligation_kind\": \"div_safety\""));
    }

    #[test]
    fn lean_export_rejects_on_crash_and_unmeasured_recursion_with_omissions() {
        let checked = crate::lower::tests::check_source_for_tests(
            "fn bad(): Int
                onCrash (true)
            {
                0
            }",
        );
        let program = lower_program(&checked);
        let mut diags = Diagnostics::new();
        let exported = export_program(&program, None, &mut diags);
        assert!(
            diags.has_errors(),
            "onCrash must fail closed in Lean export"
        );
        assert!(
            !exported.manifest.omissions.is_empty(),
            "onCrash failure must be recorded in manifest omissions"
        );

        let unmeasured = crate::lower::tests::check_source_for_tests(
            "fn spin(n: Int): Int
                ensures (return == 0)
            {
                if (n <= 0) { 0 } else { spin(n - 1) }
            }",
        );
        let uprog = lower_program(&unmeasured);
        let mut udiags = Diagnostics::new();
        let uexp = export_program(&uprog, None, &mut udiags);
        assert!(
            udiags.has_errors() && !uexp.manifest.omissions.is_empty(),
            "unmeasured recursion must fail closed in Lean export"
        );
    }

    #[test]
    fn lean_export_covers_adts_guarded_match_closures_recursion_transitions_and_floats() {
        let checked = crate::lower::tests::check_source_for_tests(
            r#"export struct Payload {
                x: Int,
            }

            export enum Msg {
                Empty,
                Data(Payload),
            }

            export struct Counter {
                n: Int,
                weight: Float,
                invariant (self.n >= 0),
                transition (self.n >= old(self.n)),
            }

            export fn plainHelper(x: Int): Int {
                x
            }

            export fn checkedHelper(x: Int): Int
                requires (x >= 0 && x < 100)
                ensures (return == x + 1)
            {
                plainHelper(x) + 1
            }

            export fn step(c: Counter, m: Msg): Counter
                requires (c.n < 50)
                ensures (return.n >= c.n)
            {
                let _ = plainHelper(c.n);
                let next = match (m) {
                    .Data(p) if (p.x > 0) => checkedHelper(c.n),
                    _ => c.n,
                };
                Counter { n: next, weight: c.weight }
            }

            export fn countDown(n: Int): Int
                requires (n >= 0)
                recurses (n decreases)
                terminates (n == 0)
                ensures (return == 0)
            {
                if (n == 0) { 0 } else { countDown(n - 1) }
            }

            export fn sumList(xs: [Int]): Int
                ensures (return == return)
            {
                xs.fold(fn(acc: Int, x: Int) => acc, 0)
            }

            export fn trapInClosure(xs: [Int]): Int
                ensures (return == return)
            {
                xs.fold(fn(acc: Int, x: Int) => acc / x, 0)
            }
            "#,
        );
        let program = lower_program(&checked);
        let mut diags = Diagnostics::new();
        let exported = export_program(&program, None, &mut diags);
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.items);
        // Topological order: Payload struct emitted before Msg enum that references it!
        let payload_pos = exported
            .model_lean
            .find("structure buri_Payload")
            .expect("Payload struct");
        let msg_pos = exported
            .model_lean
            .find("inductive buri_Msg")
            .expect("Msg enum");
        assert!(
            payload_pos < msg_pos,
            "Payload must be emitted before Msg enum that holds it"
        );
        // Contract-free helper `plainHelper` must be emitted before `checkedHelper`!
        assert!(exported.model_lean.contains("def buri_plainHelper"));
        // Guarded match must fall through to subsequent arms (not `else body`).
        assert!(
            exported.model_lean.contains("else (match m_scr_"),
            "guarded match must fall through to remaining arms:\n{}",
            exported.model_lean
        );
        // Recursion emits termination_by and termination_decrease theorem.
        assert!(exported.model_lean.contains("termination_by"));
        assert!(exported.model_lean.contains("buri_countDown_term_dec_"));
        assert!(exported.model_lean.contains("buri_countDown_term_nonneg"));
        // Closure div-by-zero emits a div_safety theorem with bound lp_ variables!
        assert!(
            exported
                .model_lean
                .contains("theorem buri_trapInClosure_div_0"),
            "division inside closure must emit div_safety theorem:\n{}",
            exported.model_lean
        );
        assert!(exported.model_lean.contains("buri_prelude_fold"));
        assert!(exported.model_lean.contains("buri_step_call_req_"));
        assert!(exported.model_lean.contains("buri_step_struct_inv_"));
        assert!(exported.model_lean.contains("buri_step_transition_0_0"));
        assert!(exported
            .manifest_json
            .contains("\"obligation_kind\": \"termination_decrease\""));
    }

    #[test]
    fn lean_export_guards_forall_over_invariant_struct() {
        let checked = crate::lower::tests::check_source_for_tests(
            "struct Positive {
                n: Int,
                invariant (self.n > 0),
            }
            fn check(): Int
                requires (forall (p: Positive) (p.n > 0))
                ensures (return == 0)
            {
                0
            }",
        );
        let program = lower_program(&checked);
        let mut diags = Diagnostics::new();
        let exported = export_program(&program, None, &mut diags);
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.items);
        assert!(
            exported.model_lean.contains("buri_Positive_inv q_"),
            "expected struct invariant guard on forall in Lean model:\n{}",
            exported.model_lean
        );
    }
}
