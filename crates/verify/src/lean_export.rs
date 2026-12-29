//! Buri-to-Lean 4 exporter for Tier 2 unbounded verification (`buri verify --lean`).
//!
//! Emits deterministic Lean 4 definitions (`BuriStd.lean`, `Generated.lean`,
//! `lakefile.toml`, and `Audit.lean`) from the exact same typed `Checked` IR
//! that Tier 1a verifies. Effectful `ctx` parameters translate uniformly into
//! an explicit `BuriEffectState` parameter so all I/O effects export cleanly.
//!
//! Every unsupported type, operator, pattern, or expression returns an explicit
//! [`LeanExportError`] with its Buri source [`Span`] instead of silently
//! substituting a fallback type, operator, or unit value.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use buri_diagnostics::diagnostics::{FileId, Span};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{
    self, Expr, ExprKind, OptionOrResult, PatKind, Pattern, PrimOp, Stmt, UnaryOp,
};
use buri_semantics::compiler::semantics::types::{
    FnId, GenericInfo, LocalId, ParamRole, Prim, Scalar, Ty, TyConId, TyDef, TyKind, VariantId,
};

/// Trusted Lean 4 standard axioms allowed in verified proof guarantees.
pub const ALLOWED_LEAN_AXIOMS: &[&str] = &["propext", "Classical.choice", "Quot.sound"];

/// Generated Lean 4 files for one Buri package.
#[derive(Clone, Debug)]
pub struct ExportedLeanPackage {
    pub lakefile_toml: String,
    pub buri_std_lean: String,
    pub generated_lean: String,
    pub audit_lean: String,
}

/// An explicit export error carrying the Buri source span of the unsupported
/// construct.
#[derive(Clone, Debug)]
pub struct LeanExportError {
    pub span: Span,
    pub message: String,
}

impl LeanExportError {
    fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// Check whether `lake build` output reports any disallowed axiom (such as
/// `sorryAx` or any user-declared axiom outside [`ALLOWED_LEAN_AXIOMS`]).
///
/// This is a defense-in-depth check alongside the Lean 4 `Audit.lean`
/// meta-checker (`Lean.Meta.isProp` + `Lean.collectAxioms`).
pub fn output_has_disallowed_axioms(output: &str) -> bool {
    if output.contains("sorryAx") {
        return true;
    }
    for line in output.lines() {
        let Some((_, rest_raw)) = line.split_once("depends on axioms:") else {
            continue;
        };
        let rest = rest_raw.trim();
        let inner = rest
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(rest);
        for raw_ax in inner.split(',') {
            let ax = raw_ax.trim();
            if ax.is_empty() {
                continue;
            }
            if !ALLOWED_LEAN_AXIOMS.contains(&ax) {
                return true;
            }
        }
    }
    false
}

/// Escape an identifier so it is always a valid Lean 4 identifier token.
///
/// In Lean 4, French guillemets (`«...»`) denote the exact same `Name` as the
/// unescaped spelling while preventing collisions with Lean keywords or
/// non-identifier characters.
pub fn lean_ident(raw: &str) -> String {
    if is_plain_lean_ident(raw) && !is_lean_keyword(raw) {
        raw.to_string()
    } else {
        let sanitized: String = raw
            .chars()
            .map(|c| match c {
                '«' | '»' | '\n' | '\r' => '_',
                other => other,
            })
            .collect();
        format!("«{sanitized}»")
    }
}

fn is_plain_lean_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'')
}

fn is_lean_keyword(s: &str) -> bool {
    matches!(
        s,
        "_" | "abbrev"
            | "at"
            | "attribute"
            | "axiom"
            | "begin"
            | "builtin_initialize"
            | "by"
            | "calc"
            | "case"
            | "catch"
            | "check"
            | "class"
            | "coinductive"
            | "command"
            | "declare_syntax_cat"
            | "decreasing_by"
            | "def"
            | "deriving"
            | "do"
            | "elab"
            | "elab_rules"
            | "else"
            | "end"
            | "eval"
            | "example"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "from"
            | "fun"
            | "guard_msgs"
            | "have"
            | "hiding"
            | "if"
            | "import"
            | "in"
            | "inductive"
            | "infix"
            | "infixl"
            | "infixr"
            | "initialize"
            | "instance"
            | "lemma"
            | "let"
            | "local"
            | "macro"
            | "macro_rules"
            | "match"
            | "mut"
            | "mutual"
            | "namespace"
            | "nomatch"
            | "noncomputable"
            | "notation"
            | "opaque"
            | "open"
            | "partial"
            | "postfix"
            | "precedence"
            | "prefix"
            | "print"
            | "private"
            | "protected"
            | "raw"
            | "rec"
            | "reduce"
            | "register_simp_attr"
            | "renaming"
            | "return"
            | "run_cmd"
            | "run_meta"
            | "scoped"
            | "section"
            | "set_option"
            | "show"
            | "sorry"
            | "structure"
            | "suffices"
            | "syntax"
            | "termination_by"
            | "then"
            | "theorem"
            | "true"
            | "try"
            | "unif_hint"
            | "universe"
            | "unsafe"
            | "variable"
            | "where"
            | "with"
            | "Prop"
            | "Sort"
            | "Type"
    )
}

fn lean_qual_name(raw: &str) -> String {
    raw.split('.').map(lean_ident).collect::<Vec<_>>().join(".")
}

struct LocalNames {
    names: HashMap<LocalId, String>,
    used: HashSet<String>,
}

impl LocalNames {
    fn new() -> Self {
        Self {
            names: HashMap::new(),
            used: HashSet::new(),
        }
    }

    fn bind(&mut self, id: LocalId, raw: &str) -> String {
        if let Some(existing) = self.names.get(&id) {
            return existing.clone();
        }
        let base_raw = if raw.is_empty() || raw == "_" {
            "v"
        } else {
            raw
        };
        let mut candidate = lean_ident(base_raw);
        if self.used.contains(&candidate) {
            let mut n = 1usize;
            loop {
                let next = lean_ident(&format!("{base_raw}_{n}"));
                if !self.used.contains(&next) {
                    candidate = next;
                    break;
                }
                n = n.saturating_add(1);
            }
        }
        self.used.insert(candidate.clone());
        self.names.insert(id, candidate.clone());
        candidate
    }

    fn fresh_name(&mut self, prefix: &str) -> String {
        let mut candidate = lean_ident(prefix);
        if self.used.contains(&candidate) {
            let mut n = 1usize;
            loop {
                let next = lean_ident(&format!("{prefix}_{n}"));
                if !self.used.contains(&next) {
                    candidate = next;
                    break;
                }
                n = n.saturating_add(1);
            }
        }
        self.used.insert(candidate.clone());
        candidate
    }

    fn get(&self, id: LocalId) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }
}

struct ExportCtx<'a> {
    checked: &'a Checked,
    exported_tycons: HashSet<TyConId>,
    exported_fns: HashSet<FnId>,
    tycon_can_derive: HashMap<TyConId, (bool, bool)>,
}

/// Export all structs, enums, functions, and named contract obligations in
/// `files` to Lean 4, along with an `Audit.lean` checking every guarantee in
/// `guarantees`.
pub fn export_package(
    checked: &Checked,
    pkg_name: &str,
    files: &[FileId],
    proof_modules: &[String],
    guarantees: &[String],
) -> Result<ExportedLeanPackage, Vec<LeanExportError>> {
    let file_set: HashSet<FileId> = files.iter().copied().collect();
    let mut errors = Vec::new();

    // 1. Collect all record/tuple structs and enums declared in `files`.
    let mut tycon_ids: Vec<TyConId> = Vec::new();
    let mut exported_tycons: HashSet<TyConId> = HashSet::new();
    let mut seen_ty_names: HashMap<String, Span> = HashMap::new();
    for (id, info) in checked.tables.tycons.entries() {
        if !file_set.contains(&info.span.file) {
            continue;
        }
        if matches!(info.def, TyDef::Prim(_)) {
            continue;
        }
        let lean_name = lean_ident(&info.name);
        if seen_ty_names.insert(lean_name, info.span).is_some() {
            errors.push(LeanExportError::new(
                info.span,
                format!(
                    "duplicate type name `{}` in Lean 4 export for package `{pkg_name}`",
                    info.name
                ),
            ));
            continue;
        }
        tycon_ids.push(id);
        exported_tycons.insert(id);
    }

    // Topologically sort type declarations so dependencies are emitted before
    // dependents (#886).
    let sorted_tycons = match topo_sort_tycons(checked, &tycon_ids, &exported_tycons) {
        Ok(order) => order,
        Err(cycle_errs) => {
            errors.extend(cycle_errs);
            Vec::new()
        }
    };

    // 2. Collect exported functions (excluding lemmas and synthetic test#N bodies).
    let mut fn_entries: Vec<(FnId, &typed::Body)> = Vec::new();
    let mut exported_fns: HashSet<FnId> = HashSet::new();
    let mut seen_fn_names: HashMap<String, Span> = HashMap::new();
    for (fid, body) in checked.bodies.iter() {
        let info = checked.tables.fn_info(fid);
        if !file_set.contains(&info.span.file) || info.is_lemma || is_test_fn_name(&info.name) {
            continue;
        }
        let lean_name = lean_ident(&info.name);
        if seen_fn_names.insert(lean_name, info.span).is_some() {
            errors.push(LeanExportError::new(
                info.span,
                format!(
                    "duplicate function name `{}` in Lean 4 export for package `{pkg_name}`",
                    info.name
                ),
            ));
            continue;
        }
        fn_entries.push((fid, body.as_ref()));
        exported_fns.insert(fid);
    }

    // Topologically sort functions so helpers are emitted before callers.
    let sorted_fns = topo_sort_fns(checked, &fn_entries, &exported_fns);

    // Precompute which types can derive `Repr` and `DecidableEq`.
    let mut tycon_can_derive: HashMap<TyConId, (bool, bool)> = HashMap::new();
    for &id in &sorted_tycons {
        let (repr, dec_eq) = compute_tycon_derives(checked, id, &tycon_can_derive);
        tycon_can_derive.insert(id, (repr, dec_eq));
    }

    let ctx = ExportCtx {
        checked,
        exported_tycons,
        exported_fns,
        tycon_can_derive,
    };

    let mut gen = String::from(
        "-- Auto-generated by `buri verify --lean`. Do not edit.\nimport BuriStd\n\nset_option linter.unusedVariables false\n\nnamespace Generated\n\n",
    );

    // Emit type declarations in topological order.
    for id in sorted_tycons {
        let info = checked.tables.tycon(id);
        let (can_repr, can_dec_eq) = ctx
            .tycon_can_derive
            .get(&id)
            .copied()
            .unwrap_or((false, false));
        match &info.def {
            TyDef::Struct { fields, .. } => {
                let _ = write!(gen, "structure {}", lean_ident(&info.name));
                for g in &info.generics {
                    let _ = write!(gen, " ({} : Type)", lean_ident(&g.name));
                }
                gen.push_str(" where\n");
                for f in fields.iter() {
                    match ctx.lean_ty(f.ty, &info.generics, f.span) {
                        Ok(ty_s) => {
                            let _ = writeln!(gen, "  {} : {}", lean_ident(&f.name), ty_s);
                        }
                        Err(e) => errors.push(e),
                    }
                }
                emit_deriving(&mut gen, can_repr, can_dec_eq);
                gen.push('\n');
            }
            TyDef::Enum { variants } => {
                let _ = write!(gen, "inductive {}", lean_ident(&info.name));
                for g in &info.generics {
                    let _ = write!(gen, " ({} : Type)", lean_ident(&g.name));
                }
                gen.push_str(" where\n");
                for v in variants.iter() {
                    let _ = write!(gen, "  | {}", lean_ident(&v.name));
                    for (fi, f) in v.fields.iter().enumerate() {
                        let fname = if f.name.starts_with(|c: char| c.is_ascii_digit()) {
                            format!("f{fi}")
                        } else {
                            lean_ident(&f.name)
                        };
                        match ctx.lean_ty(f.ty, &info.generics, f.span) {
                            Ok(ty_s) => {
                                let _ = write!(gen, " ({fname} : {ty_s})");
                            }
                            Err(e) => errors.push(e),
                        }
                    }
                    gen.push('\n');
                }
                emit_deriving(&mut gen, can_repr, can_dec_eq);
                gen.push('\n');
            }
            TyDef::Prim(_) => {}
        }
    }

    // Emit functions and named contract obligations.
    for (fid, body) in sorted_fns {
        let info = checked.tables.fn_info(fid);
        let fn_name = lean_ident(&info.name);
        let non_ctx_generics = non_ctx_generic_indices(info);

        let mut body_locals = LocalNames::new();
        let _ = write!(gen, "def {fn_name}");
        for &gi in &non_ctx_generics {
            if let Some(g) = info.generics.get(gi) {
                let _ = write!(gen, " {{{} : Type}}", lean_ident(&g.name));
            }
        }
        for (p, &plocal) in info.params.iter().zip(body.params.iter()) {
            let pname = body_locals.bind(plocal, &body.locals.get(plocal).name);
            let pty = if p.role == ParamRole::Ctx {
                Ok("BuriEffectState".to_string())
            } else {
                ctx.lean_ty(p.ty, &info.generics, p.span)
            };
            match pty {
                Ok(ty_s) => {
                    let _ = write!(gen, " ({pname} : {ty_s})");
                }
                Err(e) => errors.push(e),
            }
        }
        match ctx.lean_ty(info.ret, &info.generics, info.span) {
            Ok(ret_s) => {
                let _ = writeln!(gen, " : {ret_s} :=");
            }
            Err(e) => {
                errors.push(e);
                let _ = writeln!(gen, " : Unit :=");
            }
        }
        match ctx.lean_expr(
            &body.locals,
            &mut body_locals,
            &body.expr,
            &info.generics,
            false,
        ) {
            Ok(expr_s) => {
                let _ = writeln!(gen, "  {expr_s}");
            }
            Err(e) => errors.push(e),
        }

        if let Some(fc) = checked.fn_contracts.get(&fid) {
            if let Some(rec) = &fc.recurses {
                let mut rec_locals = LocalNames::new();
                for &cl in &fc.params {
                    rec_locals.bind(cl, &fc.locals.get(cl).name);
                }
                match ctx.lean_expr(
                    &fc.locals,
                    &mut rec_locals,
                    &rec.expr,
                    &info.generics,
                    false,
                ) {
                    Ok(rec_s) => {
                        let _ = writeln!(gen, "termination_by {rec_s}");
                    }
                    Err(e) => errors.push(e),
                }
            }
        }
        gen.push('\n');

        // Emit named contract obligations as Lean `Prop` definitions.
        if let Some(fc) = checked.fn_contracts.get(&fid) {
            for (idx, ens) in fc.ensures.iter().enumerate() {
                let label = ens
                    .name
                    .clone()
                    .unwrap_or_else(|| idx.saturating_add(1).to_string());
                let obl_name = lean_ident(&format!("{}_{}_obligation", info.name, label));
                let _ = writeln!(gen, "def {obl_name} : Prop :=");

                let mut c_locals = LocalNames::new();
                let mut binders = Vec::new();
                for &gi in &non_ctx_generics {
                    if let Some(g) = info.generics.get(gi) {
                        binders.push(format!("{{{} : Type}}", lean_ident(&g.name)));
                    }
                }
                let mut call_args = Vec::new();
                for (p, &cl) in info.params.iter().zip(fc.params.iter()) {
                    let pname = c_locals.bind(cl, &fc.locals.get(cl).name);
                    call_args.push(pname.clone());
                    let pty = if p.role == ParamRole::Ctx {
                        Ok("BuriEffectState".to_string())
                    } else {
                        ctx.lean_ty(p.ty, &info.generics, p.span)
                    };
                    match pty {
                        Ok(ty_s) => binders.push(format!("({pname} : {ty_s})")),
                        Err(e) => errors.push(e),
                    }
                }

                // Only emit `∀` when there is at least one binder (#905).
                if !binders.is_empty() {
                    let _ = writeln!(gen, "  ∀ {},", binders.join(" "));
                }
                gen.push_str("  ");

                for req in &fc.requires {
                    match ctx.lean_expr(&fc.locals, &mut c_locals, &req.expr, &info.generics, true)
                    {
                        Ok(req_s) => {
                            let _ = write!(gen, "({req_s}) → ");
                        }
                        Err(e) => errors.push(e),
                    }
                }

                // Pick a guaranteed-fresh return binding name so a parameter
                // named `ret` is never captured (#904).
                let ret_name = c_locals.fresh_name("__buri_ret");
                if let Some(rl) = fc.ret_local {
                    c_locals.names.insert(rl, ret_name.clone());
                }

                let call_str = if call_args.is_empty() {
                    fn_name.clone()
                } else {
                    format!("({fn_name} {})", call_args.join(" "))
                };
                match ctx.lean_expr(&fc.locals, &mut c_locals, &ens.expr, &info.generics, true) {
                    Ok(ens_s) => {
                        let _ = writeln!(gen, "let {ret_name} := {call_str}; ({ens_s})");
                    }
                    Err(e) => errors.push(e),
                }
                gen.push('\n');
            }
        }
    }
    gen.push_str("end Generated\n");

    if !errors.is_empty() {
        return Err(errors);
    }

    let audit = build_audit_lean(proof_modules, guarantees);

    let mut lakefile_toml = format!(
        "name = \"{pkg_name}\"\ndefaultTargets = [\"Audit\"]\n\n[[lean_lib]]\nname = \"BuriStd\"\n\n[[lean_lib]]\nname = \"Generated\"\n\n[[lean_lib]]\nname = \"Audit\"\n"
    );
    for pm in proof_modules {
        let _ = writeln!(lakefile_toml, "\n[[lean_lib]]\nname = \"{pm}\"");
    }

    let buri_std_lean = String::from(
        r#"-- Minimal Buri standard library semantics for Lean 4 verification.
abbrev BuriInt := Int

structure BuriEffectState where
  log : List String := []
  deriving Repr, DecidableEq

inductive Result (α : Type) (ε : Type) where
  | Ok (value : α)
  | Err (error : ε)
  deriving Repr, DecidableEq

abbrev BuriResult := Result

def buriBitAnd (a b : BuriInt) : BuriInt :=
  (Int64.ofInt a &&& Int64.ofInt b).toInt

def buriBitOr (a b : BuriInt) : BuriInt :=
  (Int64.ofInt a ||| Int64.ofInt b).toInt

def buriBitXor (a b : BuriInt) : BuriInt :=
  (Int64.ofInt a ^^^ Int64.ofInt b).toInt

def buriBitNot (a : BuriInt) : BuriInt :=
  (~~~ (Int64.ofInt a)).toInt
"#,
    );

    Ok(ExportedLeanPackage {
        lakefile_toml,
        buri_std_lean,
        generated_lean: gen,
        audit_lean: audit,
    })
}

fn build_audit_lean(proof_modules: &[String], guarantees: &[String]) -> String {
    let mut audit = String::from("-- Auto-generated guarantee & axiom audit.\n");
    if !guarantees.is_empty() {
        audit.push_str("import Lean\n");
    }
    audit.push_str("import Generated\n");
    for pm in proof_modules {
        let _ = writeln!(audit, "import {pm}");
    }
    audit.push('\n');
    if !guarantees.is_empty() {
        audit.push_str(
            r#"open Lean Meta in
private def buriAuditGuarantee (declName : Name) : CoreM Unit := do
  let env ← getEnv
  let some info := env.find? declName
    | throwError "Buri audit: guarantee `{declName}` not found"
  let isPropTy ← (Meta.isProp info.type).run'
  if !isPropTy then
    throwError "Buri audit: guarantee `{declName}` has type `{info.type}`, which is not a `Prop`"
  let axioms ← Lean.collectAxioms declName
  let allowed : Array Name := #[`propext, `Classical.choice, `Quot.sound]
  let disallowed := axioms.filter fun ax => !allowed.contains ax
  if !disallowed.isEmpty then
    throwError "Buri audit: guarantee `{declName}` depends on disallowed axioms: {disallowed}"

"#,
        );
        for g in guarantees {
            let q = lean_qual_name(g);
            let _ = writeln!(
                audit,
                "run_cmd Lean.Elab.Command.liftCoreM (buriAuditGuarantee `{q})"
            );
        }
    }
    audit
}

fn is_test_fn_name(name: &str) -> bool {
    name.starts_with("test#")
}

fn emit_deriving(out: &mut String, can_repr: bool, can_dec_eq: bool) {
    match (can_repr, can_dec_eq) {
        (true, true) => out.push_str("  deriving Repr, DecidableEq\n"),
        (true, false) => out.push_str("  deriving Repr\n"),
        (false, true) => out.push_str("  deriving DecidableEq\n"),
        (false, false) => {}
    }
}

fn compute_tycon_derives(
    checked: &Checked,
    id: TyConId,
    known: &HashMap<TyConId, (bool, bool)>,
) -> (bool, bool) {
    let info = checked.tables.tycon(id);
    let mut repr = true;
    let mut dec_eq = true;
    match &info.def {
        TyDef::Struct { fields, .. } => {
            for f in fields.iter() {
                let (r, d) = ty_derives(checked, f.ty, id, known);
                repr &= r;
                dec_eq &= d;
            }
        }
        TyDef::Enum { variants } => {
            for v in variants.iter() {
                for f in v.fields.iter() {
                    let (r, d) = ty_derives(checked, f.ty, id, known);
                    repr &= r;
                    dec_eq &= d;
                }
            }
        }
        TyDef::Prim(_) => {}
    }
    (repr, dec_eq)
}

fn ty_derives(
    checked: &Checked,
    ty: Ty,
    self_id: TyConId,
    known: &HashMap<TyConId, (bool, bool)>,
) -> (bool, bool) {
    match ty.kind() {
        TyKind::Unit | TyKind::Param(_) => (true, true),
        TyKind::Array(elem) => ty_derives(checked, *elem, self_id, known),
        TyKind::Tuple(elems) => {
            let mut r = true;
            let mut d = true;
            for e in *elems {
                let (er, ed) = ty_derives(checked, *e, self_id, known);
                r &= er;
                d &= ed;
            }
            (r, d)
        }
        TyKind::Fn(_, _) => (false, false),
        TyKind::Con(con, args) => {
            let (mut r, mut d) =
                if *con == self_id || *con == TyConId::OPTION || *con == TyConId::RESULT {
                    (true, true)
                } else {
                    match checked.tables.tycon(*con).def {
                        TyDef::Prim(Prim::F32 | Prim::F64) => (true, false),
                        TyDef::Prim(_) => (true, true),
                        TyDef::Struct { .. } | TyDef::Enum { .. } => {
                            known.get(con).copied().unwrap_or((true, true))
                        }
                    }
                };
            for a in *args {
                let (ar, ad) = ty_derives(checked, *a, self_id, known);
                r &= ar;
                d &= ad;
            }
            (r, d)
        }
        TyKind::Var(_) | TyKind::Ctx(_, _) | TyKind::SelfTy | TyKind::Error => (false, false),
    }
}

fn non_ctx_generic_indices(
    info: &buri_semantics::compiler::semantics::types::FnInfo,
) -> Vec<usize> {
    let mut ctx_only: HashSet<u32> = HashSet::new();
    for p in &info.params {
        if p.role == ParamRole::Ctx {
            if let TyKind::Param(idx) = p.ty.kind() {
                ctx_only.insert(*idx);
            }
        }
    }
    // If a generic parameter is also used in a non-Ctx parameter or return type,
    // keep it as a real Lean type parameter.
    let mut used_outside_ctx: HashSet<u32> = HashSet::new();
    for p in &info.params {
        if p.role != ParamRole::Ctx {
            collect_ty_params(p.ty, &mut used_outside_ctx);
        }
    }
    collect_ty_params(info.ret, &mut used_outside_ctx);
    (0..info.generics.len())
        .filter(|&i| {
            let idx = i as u32;
            !ctx_only.contains(&idx) || used_outside_ctx.contains(&idx)
        })
        .collect()
}

fn collect_ty_params(ty: Ty, out: &mut HashSet<u32>) {
    match ty.kind() {
        TyKind::Param(idx) => {
            out.insert(*idx);
        }
        TyKind::Array(e) => collect_ty_params(*e, out),
        TyKind::Tuple(es) => {
            for e in *es {
                collect_ty_params(*e, out);
            }
        }
        TyKind::Fn(ps, r) => {
            for p in *ps {
                collect_ty_params(*p, out);
            }
            collect_ty_params(*r, out);
        }
        TyKind::Con(_, args) | TyKind::Ctx(_, args) => {
            for a in *args {
                collect_ty_params(*a, out);
            }
        }
        TyKind::Unit | TyKind::Var(_) | TyKind::SelfTy | TyKind::Error => {}
    }
}

fn collect_tycon_refs(ty: Ty, out: &mut BTreeSet<TyConId>) {
    match ty.kind() {
        TyKind::Con(con, args) => {
            out.insert(*con);
            for a in *args {
                collect_tycon_refs(*a, out);
            }
        }
        TyKind::Array(e) => collect_tycon_refs(*e, out),
        TyKind::Tuple(es) => {
            for e in *es {
                collect_tycon_refs(*e, out);
            }
        }
        TyKind::Fn(ps, r) => {
            for p in *ps {
                collect_tycon_refs(*p, out);
            }
            collect_tycon_refs(*r, out);
        }
        TyKind::Ctx(_, args) => {
            for a in *args {
                collect_tycon_refs(*a, out);
            }
        }
        TyKind::Unit | TyKind::Param(_) | TyKind::Var(_) | TyKind::SelfTy | TyKind::Error => {}
    }
}

fn topo_sort_tycons(
    checked: &Checked,
    tycon_ids: &[TyConId],
    exported: &HashSet<TyConId>,
) -> Result<Vec<TyConId>, Vec<LeanExportError>> {
    let mut in_degree: HashMap<TyConId, usize> = HashMap::new();
    let mut dependents: HashMap<TyConId, Vec<TyConId>> = HashMap::new();

    for &id in tycon_ids {
        in_degree.insert(id, 0);
        dependents.entry(id).or_default();
    }

    for &id in tycon_ids {
        let info = checked.tables.tycon(id);
        let mut refs = BTreeSet::new();
        match &info.def {
            TyDef::Struct { fields, .. } => {
                for f in fields.iter() {
                    collect_tycon_refs(f.ty, &mut refs);
                }
            }
            TyDef::Enum { variants } => {
                for v in variants.iter() {
                    for f in v.fields.iter() {
                        collect_tycon_refs(f.ty, &mut refs);
                    }
                }
            }
            TyDef::Prim(_) => {}
        }
        for dep in refs {
            if dep != id && exported.contains(&dep) {
                dependents.entry(dep).or_default().push(id);
                let deg = in_degree.entry(id).or_insert(0);
                *deg = deg.saturating_add(1);
            }
        }
    }

    let mut ready: BTreeSet<(String, TyConId)> = BTreeSet::new();
    for &id in tycon_ids {
        if in_degree.get(&id).copied().unwrap_or(0) == 0 {
            ready.insert((checked.tables.tycon(id).name.clone(), id));
        }
    }

    let mut order = Vec::with_capacity(tycon_ids.len());
    while let Some((_, id)) = ready.pop_first() {
        order.push(id);
        if let Some(deps) = dependents.get(&id) {
            for &child in deps {
                if let Some(deg) = in_degree.get_mut(&child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert((checked.tables.tycon(child).name.clone(), child));
                    }
                }
            }
        }
    }

    if order.len() < tycon_ids.len() {
        let placed: HashSet<TyConId> = order.iter().copied().collect();
        let mut errs = Vec::new();
        for &id in tycon_ids {
            if !placed.contains(&id) {
                let info = checked.tables.tycon(id);
                errs.push(LeanExportError::new(
                    info.span,
                    format!(
                        "mutually recursive type declaration `{}` is not supported in Lean 4 export",
                        info.name
                    ),
                ));
            }
        }
        return Err(errs);
    }

    Ok(order)
}

fn collect_fn_refs(expr: &Expr, out: &mut BTreeSet<FnId>) {
    match &expr.kind {
        ExprKind::CallFn { func, args } => {
            out.insert(func.id);
            for a in args {
                collect_fn_refs(a, out);
            }
        }
        ExprKind::FnRef(callee) => {
            out.insert(callee.id);
        }
        ExprKind::CallValue { callee, args } => {
            collect_fn_refs(callee, out);
            for a in args {
                collect_fn_refs(a, out);
            }
        }
        ExprKind::Unary { arg, .. }
        | ExprKind::Field { base: arg, .. }
        | ExprKind::TupleIndex { base: arg, .. }
        | ExprKind::Try { base: arg, .. }
        | ExprKind::Old(arg)
        | ExprKind::CtxGet { base: arg, .. } => collect_fn_refs(arg, out),
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            collect_fn_refs(lhs, out);
            collect_fn_refs(rhs, out);
        }
        ExprKind::Prim { args, .. } => {
            let [lhs, rhs] = args.as_ref();
            collect_fn_refs(lhs, out);
            collect_fn_refs(rhs, out);
        }
        ExprKind::If { cond, then, else_ } => {
            collect_fn_refs(cond, out);
            collect_fn_refs(then, out);
            collect_fn_refs(else_, out);
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match s {
                    Stmt::Let { value, .. } | Stmt::Expr(value) => collect_fn_refs(value, out),
                }
            }
            if let Some(t) = tail {
                collect_fn_refs(t, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_fn_refs(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_fn_refs(g, out);
                }
                collect_fn_refs(&arm.body, out);
            }
        }
        ExprKind::StructLit { fields, .. }
        | ExprKind::EnumLit { args: fields, .. }
        | ExprKind::Tuple(fields)
        | ExprKind::Array { elems: fields, .. }
        | ExprKind::CallTrait { args: fields, .. }
        | ExprKind::Intrinsic { args: fields, .. } => {
            for f in fields {
                collect_fn_refs(f, out);
            }
        }
        ExprKind::StructUpdate { base, updates, .. } => {
            collect_fn_refs(base, out);
            for (_, v) in updates {
                collect_fn_refs(v, out);
            }
        }
        ExprKind::Index { base, index, .. } => {
            collect_fn_refs(base, out);
            collect_fn_refs(index, out);
        }
        ExprKind::Lambda { body, .. } => collect_fn_refs(body, out),
        ExprKind::Forall(fa) => {
            if let Some(c) = &fa.cond {
                collect_fn_refs(c, out);
            }
            collect_fn_refs(&fa.body, out);
        }
        ExprKind::CtxLit { bindings, .. } => {
            for (_, e) in bindings {
                collect_fn_refs(e, out);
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
        | ExprKind::CallFunc { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Closure { .. }
        | ExprKind::Template { .. }
        | ExprKind::CtxCall { .. }
        | ExprKind::Error => {}
    }
}

fn topo_sort_fns<'a>(
    checked: &Checked,
    fn_entries: &[(FnId, &'a typed::Body)],
    exported: &HashSet<FnId>,
) -> Vec<(FnId, &'a typed::Body)> {
    let body_map: HashMap<FnId, &'a typed::Body> = fn_entries.iter().copied().collect();
    let mut in_degree: HashMap<FnId, usize> = HashMap::new();
    let mut callers: HashMap<FnId, Vec<FnId>> = HashMap::new();

    for &(fid, _) in fn_entries {
        in_degree.insert(fid, 0);
        callers.entry(fid).or_default();
    }

    for &(fid, body) in fn_entries {
        let mut refs = BTreeSet::new();
        collect_fn_refs(&body.expr, &mut refs);
        for callee in refs {
            if callee != fid && exported.contains(&callee) {
                callers.entry(callee).or_default().push(fid);
                let deg = in_degree.entry(fid).or_insert(0);
                *deg = deg.saturating_add(1);
            }
        }
    }

    let mut ready: BTreeSet<(String, FnId)> = BTreeSet::new();
    for &(fid, _) in fn_entries {
        if in_degree.get(&fid).copied().unwrap_or(0) == 0 {
            ready.insert((checked.tables.fn_info(fid).name.clone(), fid));
        }
    }

    let mut order = Vec::with_capacity(fn_entries.len());
    while let Some((_, fid)) = ready.pop_first() {
        if let Some(&body) = body_map.get(&fid) {
            order.push((fid, body));
        }
        if let Some(cs) = callers.get(&fid) {
            for &caller in cs {
                if let Some(deg) = in_degree.get_mut(&caller) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert((checked.tables.fn_info(caller).name.clone(), caller));
                    }
                }
            }
        }
    }

    // If any functions are mutually recursive, append them deterministically by
    // name so the caller still gets all definitions (Lean will report mutual
    // recursion if needed).
    if order.len() < fn_entries.len() {
        let placed: HashSet<FnId> = order.iter().map(|(f, _)| *f).collect();
        let mut remaining: Vec<(FnId, &'a typed::Body)> = fn_entries
            .iter()
            .copied()
            .filter(|(f, _)| !placed.contains(f))
            .collect();
        remaining.sort_by_key(|(f, _)| checked.tables.fn_info(*f).name.clone());
        order.extend(remaining);
    }

    order
}

impl<'a> ExportCtx<'a> {
    fn lean_ty(
        &self,
        ty: Ty,
        generics: &[GenericInfo],
        span: Span,
    ) -> Result<String, LeanExportError> {
        match ty.kind() {
            TyKind::Unit => Ok("Unit".to_string()),
            TyKind::Array(elem) => Ok(format!("(List {})", self.lean_ty(*elem, generics, span)?)),
            TyKind::Tuple(elems) => match *elems {
                [] => Ok("Unit".to_string()),
                [only] => self.lean_ty(*only, generics, span),
                many => {
                    let parts: Result<Vec<_>, _> = many
                        .iter()
                        .map(|e| self.lean_ty(*e, generics, span))
                        .collect();
                    Ok(format!("({})", parts?.join(" × ")))
                }
            },
            TyKind::Param(idx) => {
                let g = generics.get(*idx as usize).ok_or_else(|| {
                    LeanExportError::new(
                        span,
                        format!("unknown generic type parameter #{idx} in Lean 4 export"),
                    )
                })?;
                Ok(lean_ident(&g.name))
            }
            TyKind::Fn(params, ret) => {
                let ret_s = self.lean_ty(*ret, generics, span)?;
                if params.is_empty() {
                    Ok(format!("(Unit → {ret_s})"))
                } else {
                    let parts: Result<Vec<_>, _> = params
                        .iter()
                        .map(|p| self.lean_ty(*p, generics, span))
                        .collect();
                    Ok(format!("({} → {ret_s})", parts?.join(" → ")))
                }
            }
            TyKind::Con(con, args) => {
                if *con == TyConId::OPTION {
                    let [inner] = *args else {
                        return Err(LeanExportError::new(
                            span,
                            "expected 1 type argument for `Option` in Lean 4 export",
                        ));
                    };
                    return Ok(format!(
                        "(Option {})",
                        self.lean_ty(*inner, generics, span)?
                    ));
                }
                if *con == TyConId::RESULT {
                    let [ok_ty, err_ty] = *args else {
                        return Err(LeanExportError::new(
                            span,
                            "expected 2 type arguments for `Result` in Lean 4 export",
                        ));
                    };
                    return Ok(format!(
                        "(Result {} {})",
                        self.lean_ty(*ok_ty, generics, span)?,
                        self.lean_ty(*err_ty, generics, span)?
                    ));
                }
                let info = self.checked.tables.tycon(*con);
                match info.def {
                    TyDef::Prim(Prim::I64 | Prim::I32 | Prim::I16 | Prim::I8 | Prim::I128) => {
                        Ok("BuriInt".to_string())
                    }
                    TyDef::Prim(Prim::U64 | Prim::U32 | Prim::U16 | Prim::U8 | Prim::U128) => {
                        Ok("Nat".to_string())
                    }
                    TyDef::Prim(Prim::Bool) => Ok("Bool".to_string()),
                    TyDef::Prim(Prim::Str) => Ok("String".to_string()),
                    TyDef::Prim(Prim::Char) => Ok("Char".to_string()),
                    TyDef::Prim(Prim::F64 | Prim::F32) => Ok("Float".to_string()),
                    TyDef::Prim(Prim::Template) => Err(LeanExportError::new(
                        span,
                        "template types are not supported in Lean 4 export",
                    )),
                    TyDef::Struct { .. } | TyDef::Enum { .. } => {
                        if !self.exported_tycons.contains(con) {
                            return Err(LeanExportError::new(
                                span,
                                format!(
                                    "type `{}` is not exported in this package's Lean 4 proof target",
                                    info.name
                                ),
                            ));
                        }
                        let name = lean_ident(&info.name);
                        if args.is_empty() {
                            Ok(name)
                        } else {
                            let arg_s: Result<Vec<_>, _> = args
                                .iter()
                                .map(|a| self.lean_ty(*a, generics, span))
                                .collect();
                            Ok(format!("({name} {})", arg_s?.join(" ")))
                        }
                    }
                }
            }
            TyKind::Var(_) | TyKind::Ctx(_, _) | TyKind::SelfTy | TyKind::Error => {
                Err(LeanExportError::new(
                    span,
                    format!("unsupported type `{:?}` in Lean 4 export", ty.kind()),
                ))
            }
        }
    }

    fn lean_expr(
        &self,
        locals: &typed::Locals,
        local_names: &mut LocalNames,
        expr: &Expr,
        generics: &[GenericInfo],
        in_prop: bool,
    ) -> Result<String, LeanExportError> {
        let is_bool_ty = matches!(
            expr.ty.kind(),
            TyKind::Con(con, _) if matches!(self.checked.tables.tycon(*con).def, TyDef::Prim(Prim::Bool))
        );
        let wrap_bool_in_prop = |s: String| -> String {
            if in_prop && is_bool_ty {
                format!("({s} = true)")
            } else {
                s
            }
        };

        match &expr.kind {
            ExprKind::Int(m, neg) => {
                let v = m.get();
                if *neg {
                    Ok(format!("(-{v})"))
                } else {
                    Ok(format!("{v}"))
                }
            }
            ExprKind::Float(f) => {
                if f.is_finite() {
                    Ok(format!("({f:?} : Float)"))
                } else {
                    Err(LeanExportError::new(
                        expr.span,
                        "non-finite float literal is not supported in Lean 4 export",
                    ))
                }
            }
            ExprKind::Bool(b) => {
                if in_prop {
                    Ok(if *b { "True" } else { "False" }.to_string())
                } else {
                    Ok(b.to_string())
                }
            }
            ExprKind::Str(s) => Ok(format!("{s:?}")),
            ExprKind::Char(c) => Ok(format!("(Char.ofNat {})", *c as u32)),
            ExprKind::Unit => Ok("()".to_string()),
            ExprKind::Local(l) => {
                let name = local_names.get(*l).ok_or_else(|| {
                    LeanExportError::new(
                        expr.span,
                        format!(
                            "unbound local `{}` in Lean 4 export",
                            locals.get(*l).name
                        ),
                    )
                })?;
                Ok(wrap_bool_in_prop(name.to_string()))
            }
            ExprKind::Unary { op, prim, arg } => match op {
                UnaryOp::Neg => {
                    let a = self.lean_expr(locals, local_names, arg, generics, false)?;
                    Ok(format!("(-{a})"))
                }
                UnaryOp::Not => {
                    if in_prop {
                        let a = self.lean_expr(locals, local_names, arg, generics, true)?;
                        Ok(format!("(¬ {a})"))
                    } else {
                        let a = self.lean_expr(locals, local_names, arg, generics, false)?;
                        Ok(format!("(!{a})"))
                    }
                }
                UnaryOp::BitNot => {
                    let a = self.lean_expr(locals, local_names, arg, generics, false)?;
                    match prim {
                        Scalar::I8 | Scalar::I16 | Scalar::I32 | Scalar::I64 | Scalar::I128 => {
                            Ok(format!("(buriBitNot {a})"))
                        }
                        _ => Err(LeanExportError::new(
                            expr.span,
                            format!(
                                "bitwise NOT on `{}` is not supported in Lean 4 export",
                                prim.name()
                            ),
                        )),
                    }
                }
            },
            ExprKind::And { lhs, rhs } => {
                let l = self.lean_expr(locals, local_names, lhs, generics, in_prop)?;
                let r = self.lean_expr(locals, local_names, rhs, generics, in_prop)?;
                if in_prop {
                    Ok(format!("({l} ∧ {r})"))
                } else {
                    Ok(format!("({l} && {r})"))
                }
            }
            ExprKind::Or { lhs, rhs } => {
                let l = self.lean_expr(locals, local_names, lhs, generics, in_prop)?;
                let r = self.lean_expr(locals, local_names, rhs, generics, in_prop)?;
                if in_prop {
                    Ok(format!("({l} ∨ {r})"))
                } else {
                    Ok(format!("({l} || {r})"))
                }
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = args.as_ref();
                let l = self.lean_expr(locals, local_names, lhs, generics, false)?;
                let r = self.lean_expr(locals, local_names, rhs, generics, false)?;
                let is_signed = matches!(
                    prim,
                    Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 | Prim::I128
                );
                let is_unsigned = matches!(
                    prim,
                    Prim::U8 | Prim::U16 | Prim::U32 | Prim::U64 | Prim::U128
                );
                let is_float = matches!(prim, Prim::F32 | Prim::F64);
                match op {
                    PrimOp::Add => Ok(format!("({l} + {r})")),
                    PrimOp::Sub => Ok(format!("({l} - {r})")),
                    PrimOp::Mul => Ok(format!("({l} * {r})")),
                    PrimOp::Div => {
                        if is_signed {
                            // Buri `/` truncates toward zero (#892).
                            Ok(format!("(Int.tdiv {l} {r})"))
                        } else if is_unsigned || is_float {
                            Ok(format!("({l} / {r})"))
                        } else {
                            Err(LeanExportError::new(
                                expr.span,
                                format!(
                                    "division on `{}` is not supported in Lean 4 export",
                                    prim.name()
                                ),
                            ))
                        }
                    }
                    PrimOp::Rem => {
                        if is_signed {
                            // Buri `%` takes the sign of the dividend (#892).
                            Ok(format!("(Int.tmod {l} {r})"))
                        } else if is_unsigned {
                            Ok(format!("({l} % {r})"))
                        } else {
                            Err(LeanExportError::new(
                                expr.span,
                                format!(
                                    "remainder on `{}` is not supported in Lean 4 export",
                                    prim.name()
                                ),
                            ))
                        }
                    }
                    PrimOp::BitAnd => {
                        if is_signed {
                            Ok(format!("(buriBitAnd {l} {r})"))
                        } else if is_unsigned {
                            Ok(format!("(Nat.land {l} {r})"))
                        } else {
                            Err(LeanExportError::new(
                                expr.span,
                                format!(
                                    "bitwise AND on `{}` is not supported in Lean 4 export",
                                    prim.name()
                                ),
                            ))
                        }
                    }
                    PrimOp::BitOr => {
                        if is_signed {
                            Ok(format!("(buriBitOr {l} {r})"))
                        } else if is_unsigned {
                            Ok(format!("(Nat.lor {l} {r})"))
                        } else {
                            Err(LeanExportError::new(
                                expr.span,
                                format!(
                                    "bitwise OR on `{}` is not supported in Lean 4 export",
                                    prim.name()
                                ),
                            ))
                        }
                    }
                    PrimOp::BitXor => {
                        if is_signed {
                            Ok(format!("(buriBitXor {l} {r})"))
                        } else if is_unsigned {
                            Ok(format!("(Nat.xor {l} {r})"))
                        } else {
                            Err(LeanExportError::new(
                                expr.span,
                                format!(
                                    "bitwise XOR on `{}` is not supported in Lean 4 export",
                                    prim.name()
                                ),
                            ))
                        }
                    }
                    PrimOp::Eq => {
                        if in_prop {
                            Ok(format!("({l} = {r})"))
                        } else if is_float {
                            Ok(format!("({l} == {r})"))
                        } else {
                            Ok(format!("(decide ({l} = {r}))"))
                        }
                    }
                    PrimOp::Ne => {
                        if in_prop {
                            Ok(format!("({l} ≠ {r})"))
                        } else if is_float {
                            Ok(format!("({l} != {r})"))
                        } else {
                            Ok(format!("(decide ({l} ≠ {r}))"))
                        }
                    }
                    PrimOp::Lt => {
                        if in_prop || is_float {
                            Ok(format!("({l} < {r})"))
                        } else {
                            Ok(format!("(decide ({l} < {r}))"))
                        }
                    }
                    PrimOp::Le => {
                        if in_prop || is_float {
                            Ok(format!("({l} ≤ {r})"))
                        } else {
                            Ok(format!("(decide ({l} ≤ {r}))"))
                        }
                    }
                    PrimOp::Gt => {
                        if in_prop || is_float {
                            Ok(format!("({l} > {r})"))
                        } else {
                            Ok(format!("(decide ({l} > {r}))"))
                        }
                    }
                    PrimOp::Ge => {
                        if in_prop || is_float {
                            Ok(format!("({l} ≥ {r})"))
                        } else {
                            Ok(format!("(decide ({l} ≥ {r}))"))
                        }
                    }
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let c = self.lean_expr(locals, local_names, cond, generics, false)?;
                let t = self.lean_expr(locals, local_names, then, generics, in_prop)?;
                let e = self.lean_expr(locals, local_names, else_, generics, in_prop)?;
                Ok(format!("(if {c} then {t} else {e})"))
            }
            ExprKind::Block { stmts, tail } => {
                self.lean_block(locals, local_names, stmts, tail.as_deref(), generics, in_prop)
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut = self.lean_expr(locals, local_names, scrutinee, generics, false)?;
                let mut out = format!("(match {scrut} with");
                for arm in arms {
                    if arm.guard.is_some() {
                        return Err(LeanExportError::new(
                            arm.span,
                            "match guards are not supported in Lean 4 export",
                        ));
                    }
                    let pat_s = self.lean_pattern(locals, local_names, &arm.pattern)?;
                    let body_s = self.lean_expr(locals, local_names, &arm.body, generics, in_prop)?;
                    let _ = write!(out, "\n  | {pat_s} => {body_s}");
                }
                out.push(')');
                Ok(out)
            }
            ExprKind::CallFn { func, args } => {
                let finfo = self.checked.tables.fn_info(func.id);
                if !self.exported_fns.contains(&func.id) {
                    return Err(LeanExportError::new(
                        expr.span,
                        format!(
                            "call to external or unexported function `{}` is not supported in Lean 4 export",
                            finfo.name
                        ),
                    ));
                }
                let name = lean_ident(&finfo.name);
                let call_s = if args.is_empty() {
                    name
                } else {
                    let a: Result<Vec<_>, _> = args
                        .iter()
                        .map(|e| self.lean_expr(locals, local_names, e, generics, false))
                        .collect();
                    format!("({name} {})", a?.join(" "))
                };
                Ok(wrap_bool_in_prop(call_s))
            }
            ExprKind::CallValue { callee, args } => {
                let c = self.lean_expr(locals, local_names, callee, generics, false)?;
                let call_s = if args.is_empty() {
                    format!("({c} ())")
                } else {
                    let a: Result<Vec<_>, _> = args
                        .iter()
                        .map(|e| self.lean_expr(locals, local_names, e, generics, false))
                        .collect();
                    format!("({c} {})", a?.join(" "))
                };
                Ok(wrap_bool_in_prop(call_s))
            }
            ExprKind::FnRef(callee) => {
                let finfo = self.checked.tables.fn_info(callee.id);
                if !self.exported_fns.contains(&callee.id) {
                    return Err(LeanExportError::new(
                        expr.span,
                        format!(
                            "reference to external or unexported function `{}` is not supported in Lean 4 export",
                            finfo.name
                        ),
                    ));
                }
                Ok(lean_ident(&finfo.name))
            }
            ExprKind::Lambda { params, body, .. } => {
                let pnames: Vec<String> = params
                    .iter()
                    .map(|&p| local_names.bind(p, &locals.get(p).name))
                    .collect();
                let b = self.lean_expr(locals, local_names, body, generics, false)?;
                if pnames.is_empty() {
                    Ok(format!("(fun (_ : Unit) => {b})"))
                } else {
                    Ok(format!("(fun {} => {b})", pnames.join(" ")))
                }
            }
            ExprKind::Field { base, index } => {
                let b = self.lean_expr(locals, local_names, base, generics, false)?;
                let fname = match base.ty.kind() {
                    TyKind::Con(con, _) => match &self.checked.tables.tycon(*con).def {
                        TyDef::Struct { fields, .. } => lean_ident(&fields.get(*index).name),
                        _ => {
                            return Err(LeanExportError::new(
                                expr.span,
                                "field access on non-struct type is not supported in Lean 4 export",
                            ));
                        }
                    },
                    _ => {
                        return Err(LeanExportError::new(
                            expr.span,
                            "field access on non-nominal type is not supported in Lean 4 export",
                        ));
                    }
                };
                Ok(wrap_bool_in_prop(format!("({b}).{fname}")))
            }
            ExprKind::TupleIndex { base, index } => {
                let b = self.lean_expr(locals, local_names, base, generics, false)?;
                let arity = match base.ty.kind() {
                    TyKind::Tuple(es) => es.len(),
                    _ => {
                        return Err(LeanExportError::new(
                            expr.span,
                            "tuple projection on non-tuple type in Lean 4 export",
                        ));
                    }
                };
                let idx = index.index();
                let proj = if arity <= 1 {
                    b
                } else {
                    let mut s = format!("({b})");
                    for _ in 0..idx {
                        s.push_str(".2");
                    }
                    if idx.saturating_add(1) < arity {
                        s.push_str(".1");
                    }
                    s
                };
                Ok(wrap_bool_in_prop(proj))
            }
            ExprKind::StructLit { con, targs, fields } => {
                let info = self.checked.tables.tycon(*con);
                if !self.exported_tycons.contains(con) {
                    return Err(LeanExportError::new(
                        expr.span,
                        format!(
                            "struct literal `{}` is not exported in this package's Lean 4 proof target",
                            info.name
                        ),
                    ));
                }
                let fdefs = match &info.def {
                    TyDef::Struct { fields, .. } => fields.as_slice(),
                    TyDef::Enum { .. } | TyDef::Prim(_) => {
                        return Err(LeanExportError::new(
                            expr.span,
                            format!("`{}` is not a struct in Lean 4 export", info.name),
                        ));
                    }
                };
                let ty_s = if targs.is_empty() {
                    lean_ident(&info.name)
                } else {
                    let ts: Result<Vec<_>, _> = targs
                        .iter()
                        .map(|t| self.lean_ty(*t, generics, expr.span))
                        .collect();
                    format!("({} {})", lean_ident(&info.name), ts?.join(" "))
                };
                if fdefs.is_empty() {
                    return Ok(format!("({}.mk : {ty_s})", lean_ident(&info.name)));
                }
                let mut parts = Vec::with_capacity(fdefs.len());
                for (fd, fv) in fdefs.iter().zip(fields.iter()) {
                    let v = self.lean_expr(locals, local_names, fv, generics, false)?;
                    parts.push(format!("{} := {v}", lean_ident(&fd.name)));
                }
                Ok(format!("({{ {} }} : {ty_s})", parts.join(", ")))
            }
            ExprKind::StructUpdate { con, base, updates } => {
                let info = self.checked.tables.tycon(*con);
                if !self.exported_tycons.contains(con) {
                    return Err(LeanExportError::new(
                        expr.span,
                        format!(
                            "struct update `{}` is not exported in this package's Lean 4 proof target",
                            info.name
                        ),
                    ));
                }
                let TyDef::Struct { fields, .. } = &info.def else {
                    return Err(LeanExportError::new(
                        expr.span,
                        format!("`{}` is not a struct in Lean 4 export", info.name),
                    ));
                };
                let b = self.lean_expr(locals, local_names, base, generics, false)?;
                let mut parts = Vec::with_capacity(updates.len());
                for (fid, fv) in updates {
                    let fname = lean_ident(&fields.get(*fid).name);
                    let v = self.lean_expr(locals, local_names, fv, generics, false)?;
                    parts.push(format!("{fname} := {v}"));
                }
                Ok(format!("({{ {b} with {} }})", parts.join(", ")))
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let ctor = self.enum_ctor_name(*con, *variant, expr.span)?;
                if args.is_empty() {
                    Ok(ctor)
                } else {
                    let a: Result<Vec<_>, _> = args
                        .iter()
                        .map(|e| self.lean_expr(locals, local_names, e, generics, false))
                        .collect();
                    Ok(format!("({ctor} {})", a?.join(" ")))
                }
            }
            ExprKind::Tuple(elems) => match elems.as_slice() {
                [] => Ok("()".to_string()),
                [only] => self.lean_expr(locals, local_names, only, generics, false),
                many => {
                    let parts: Result<Vec<_>, _> = many
                        .iter()
                        .map(|e| self.lean_expr(locals, local_names, e, generics, false))
                        .collect();
                    Ok(format!("({})", parts?.join(", ")))
                }
            },
            ExprKind::Array { elems, .. } => {
                let parts: Result<Vec<_>, _> = elems
                    .iter()
                    .map(|e| self.lean_expr(locals, local_names, e, generics, false))
                    .collect();
                Ok(format!("[{}]", parts?.join(", ")))
            }
            ExprKind::Forall(fa) => {
                if !in_prop {
                    return Err(LeanExportError::new(
                        expr.span,
                        "`forall` outside proposition context is not supported in Lean 4 export",
                    ));
                }
                let vname = local_names.bind(fa.var, &locals.get(fa.var).name);
                let vty = self.lean_ty(fa.var_ty, generics, expr.span)?;
                let body_s = self.lean_expr(locals, local_names, &fa.body, generics, true)?;
                if let Some(cond) = &fa.cond {
                    let cond_s = self.lean_expr(locals, local_names, cond, generics, true)?;
                    Ok(format!("(∀ ({vname} : {vty}), ({cond_s}) → ({body_s}))"))
                } else {
                    Ok(format!("(∀ ({vname} : {vty}), ({body_s}))"))
                }
            }
            ExprKind::Try { .. } => Err(LeanExportError::new(
                expr.span,
                "nested `?` expression is not supported in Lean 4 export; bind it in a `let` statement",
            )),
            other => Err(LeanExportError::new(
                expr.span,
                format!(
                    "unsupported expression `{}` in Lean 4 export",
                    expr_kind_label(other)
                ),
            )),
        }
    }

    fn lean_block(
        &self,
        locals: &typed::Locals,
        local_names: &mut LocalNames,
        stmts: &[Stmt],
        tail: Option<&Expr>,
        generics: &[GenericInfo],
        in_prop: bool,
    ) -> Result<String, LeanExportError> {
        // Translate statements in order so bindings are registered before
        // subsequent statements and the tail expression.
        enum Step {
            Let {
                pat: String,
                val: String,
            },
            TryLet {
                kind: OptionOrResult,
                pat: String,
                base: String,
                err_name: String,
            },
            Expr {
                val: String,
            },
        }

        let mut steps = Vec::with_capacity(stmts.len());
        for st in stmts {
            match st {
                Stmt::Let { pattern, value, .. } => {
                    if let ExprKind::Try { base, kind } = &value.kind {
                        let base_s = self.lean_expr(locals, local_names, base, generics, false)?;
                        let pat_s = self.lean_pattern(locals, local_names, pattern)?;
                        let err_name = local_names.fresh_name("__buri_try_err");
                        steps.push(Step::TryLet {
                            kind: *kind,
                            pat: pat_s,
                            base: base_s,
                            err_name,
                        });
                    } else {
                        let val_s = self.lean_expr(locals, local_names, value, generics, false)?;
                        let pat_s = self.lean_pattern(locals, local_names, pattern)?;
                        steps.push(Step::Let {
                            pat: pat_s,
                            val: val_s,
                        });
                    }
                }
                Stmt::Expr(e) => {
                    let val_s = self.lean_expr(locals, local_names, e, generics, false)?;
                    steps.push(Step::Expr { val: val_s });
                }
            }
        }

        let mut acc = match tail {
            Some(t) => self.lean_expr(locals, local_names, t, generics, in_prop)?,
            None => "()".to_string(),
        };

        for step in steps.into_iter().rev() {
            acc = match step {
                Step::Let { pat, val } => format!("(let {pat} := {val}; {acc})"),
                Step::Expr { val } => format!("(let _ := {val}; {acc})"),
                Step::TryLet {
                    kind,
                    pat,
                    base,
                    err_name,
                } => match kind {
                    OptionOrResult::Result => format!(
                        "(match {base} with\n  | Result.Err {err_name} => Result.Err {err_name}\n  | Result.Ok {pat} => {acc})"
                    ),
                    OptionOrResult::Option => format!(
                        "(match {base} with\n  | Option.none => Option.none\n  | Option.some {pat} => {acc})"
                    ),
                },
            };
        }

        Ok(acc)
    }

    fn lean_pattern(
        &self,
        locals: &typed::Locals,
        local_names: &mut LocalNames,
        pattern: &Pattern,
    ) -> Result<String, LeanExportError> {
        match &pattern.kind {
            PatKind::Wild => Ok("_".to_string()),
            PatKind::Bind { local, sub } => {
                let name = local_names.bind(*local, &locals.get(*local).name);
                if let Some(sub_pat) = sub {
                    let sub_s = self.lean_pattern(locals, local_names, sub_pat)?;
                    Ok(format!("({name}@{sub_s})"))
                } else {
                    Ok(name)
                }
            }
            PatKind::Int(m, neg) => {
                let v = m.get();
                if *neg {
                    Ok(format!("(-{v})"))
                } else {
                    Ok(format!("{v}"))
                }
            }
            PatKind::Bool(b) => Ok(b.to_string()),
            PatKind::Str(s) => Ok(format!("{s:?}")),
            PatKind::Char(c) => Ok(format!("(Char.ofNat {})", *c as u32)),
            PatKind::Unit => Ok("()".to_string()),
            PatKind::Tuple(ps) => match ps.as_slice() {
                [] => Ok("()".to_string()),
                [only] => self.lean_pattern(locals, local_names, only),
                many => {
                    let parts: Result<Vec<_>, _> = many
                        .iter()
                        .map(|p| self.lean_pattern(locals, local_names, p))
                        .collect();
                    Ok(format!("({})", parts?.join(", ")))
                }
            },
            PatKind::Struct { con, fields } => {
                let info = self.checked.tables.tycon(*con);
                if !self.exported_tycons.contains(con) {
                    return Err(LeanExportError::new(
                        pattern.span,
                        format!(
                            "struct pattern `{}` is not exported in this package's Lean 4 proof target",
                            info.name
                        ),
                    ));
                }
                let TyDef::Struct { fields: fdefs, .. } = &info.def else {
                    return Err(LeanExportError::new(
                        pattern.span,
                        format!("`{}` is not a struct in Lean 4 export", info.name),
                    ));
                };
                let mut parts = Vec::with_capacity(fields.len());
                for fp in fields {
                    let fname = lean_ident(&fdefs.get(fp.index).name);
                    let pat_s = self.lean_pattern(locals, local_names, &fp.pattern)?;
                    parts.push(format!("{fname} := {pat_s}"));
                }
                Ok(format!("{{ {} }}", parts.join(", ")))
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                let ctor = self.enum_ctor_name(*con, *variant, pattern.span)?;
                if *con == TyConId::OPTION {
                    return if *variant == VariantId::NONE {
                        Ok(ctor)
                    } else {
                        let p = match fields.first() {
                            Some(fp) => self.lean_pattern(locals, local_names, &fp.pattern)?,
                            None => "_".to_string(),
                        };
                        Ok(format!("({ctor} {p})"))
                    };
                }
                if *con == TyConId::RESULT {
                    let p = match fields.first() {
                        Some(fp) => self.lean_pattern(locals, local_names, &fp.pattern)?,
                        None => "_".to_string(),
                    };
                    return Ok(format!("({ctor} {p})"));
                }
                let info = self.checked.tables.tycon(*con);
                let vinfo = info.variant(*variant);
                if vinfo.fields.is_empty() {
                    Ok(ctor)
                } else {
                    let mut by_idx: BTreeMap<usize, String> = BTreeMap::new();
                    for fp in fields {
                        let p = self.lean_pattern(locals, local_names, &fp.pattern)?;
                        by_idx.insert(fp.index.index(), p);
                    }
                    let mut args = Vec::with_capacity(vinfo.fields.len());
                    for fi in 0..vinfo.fields.len() {
                        args.push(by_idx.remove(&fi).unwrap_or_else(|| "_".to_string()));
                    }
                    Ok(format!("({ctor} {})", args.join(" ")))
                }
            }
            PatKind::Or(ps) => {
                let parts: Result<Vec<_>, _> = ps
                    .iter()
                    .map(|p| self.lean_pattern(locals, local_names, p))
                    .collect();
                Ok(parts?.join(" | "))
            }
            PatKind::Float(_) | PatKind::Number { .. } | PatKind::Array { .. } | PatKind::Error => {
                Err(LeanExportError::new(
                    pattern.span,
                    "unsupported pattern in Lean 4 export",
                ))
            }
        }
    }

    fn enum_ctor_name(
        &self,
        con: TyConId,
        variant: VariantId,
        span: Span,
    ) -> Result<String, LeanExportError> {
        if con == TyConId::OPTION {
            return Ok(if variant == VariantId::SOME {
                "Option.some".to_string()
            } else {
                "Option.none".to_string()
            });
        }
        if con == TyConId::RESULT {
            return Ok(if variant == VariantId::OK {
                "Result.Ok".to_string()
            } else {
                "Result.Err".to_string()
            });
        }
        let info = self.checked.tables.tycon(con);
        if !self.exported_tycons.contains(&con) {
            return Err(LeanExportError::new(
                span,
                format!(
                    "enum `{}` is not exported in this package's Lean 4 proof target",
                    info.name
                ),
            ));
        }
        let vinfo = info.variant(variant);
        Ok(format!(
            "{}.{}",
            lean_ident(&info.name),
            lean_ident(&vinfo.name)
        ))
    }
}

fn expr_kind_label(kind: &ExprKind) -> &'static str {
    match kind {
        ExprKind::Const(_) => "module constant",
        ExprKind::CallTrait { .. } => "trait/effect method call",
        ExprKind::Index { .. } => "array indexing",
        ExprKind::Old(_) => "old(...) expression",
        ExprKind::Template { .. } => "string template",
        ExprKind::CtxLit { .. } => "context literal",
        ExprKind::CtxGet { .. } => "context lookup",
        ExprKind::CtxCall { .. } => "context constructor call",
        ExprKind::Intrinsic { .. } => "runtime intrinsic",
        ExprKind::FuncRef(_)
        | ExprKind::CallFunc { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Closure { .. } => "lowered IR expression",
        ExprKind::Error => "error expression",
        _ => "expression",
    }
}
