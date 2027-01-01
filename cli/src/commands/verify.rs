//! `buri verify`: run static contract, invariant, durability, and refinement
//! verification on targets, with optional `--json` reporting and `--lean`
//! Lean 4 export + axiom audit (covering both generated theorems and `BUILD.buri`
//! `proofs { sources, guarantees }` blocks).

#![allow(
    clippy::single_match,
    reason = "match avoids LLVM branch-coverage counters on defensive internal guards"
)]

use std::collections::{BTreeSet, HashSet};
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use buri_verify::cache::VerifyCache;
use buri_verify::report::{
    Executability, LeanAuditDeclaration, LeanAuditReport, LeanAuditSource, LeanAuditStatus,
    ObligationRecord, ObligationStatus, VerificationReport,
};

use crate::build::cache::hash_bytes;
use crate::build::session;
use crate::build::workspace::{Rule, TargetId, Workspace};
use crate::commands::arguments;
use crate::compiler::driver;
use crate::compiler::modules::{Role, Unit};
use crate::diagnostics::{Diagnostic, Diagnostics, FileId, Span};

pub fn command_verify(args: &arguments::Args) -> i32 {
    let (mut session, targets) = match session::open_and_resolve(&args.flags, &args.targets) {
        Ok(opened) => opened,
        Err(code) => return code as i32,
    };
    let units: Vec<Unit> = targets
        .iter()
        .map(|&target| Unit {
            target: Some(target),
            platform: None,
            entry: None,
            with_tests: true,
        })
        .collect();
    let mut all_diags = Diagnostics::new();
    let mut verified_files: HashSet<FileId> = HashSet::new();
    let mut untrusted_callees: HashSet<(FileId, String)> = HashSet::new();
    let mut audited_proof_targets: HashSet<TargetId> = HashSet::new();
    let mut report = VerificationReport::default();

    let cache_path = crate::build::cache::dir_for(&session.workspace.root)
        .join("verify")
        .join("closed-ir.cache");
    let mut vcache = match (args.flags.force, args.flags.lean) {
        (false, false) => Some(VerifyCache::load(&cache_path)),
        _ => None,
    };

    match args.flags.lean {
        true => {
            let lean_dir =
                crate::build::cache::dir_for(&session.workspace.root).join("verify-lean");
            let _ = std::fs::remove_dir_all(&lean_dir);
        }
        false => {}
    }

    for unit in &units {
        let analysis = driver::analyze(
            Some(&session.workspace),
            &mut session.map,
            &mut session.parsed,
            unit,
        );
        all_diags.extend(analysis.diagnostics.items.iter().cloned());
        if analysis.diagnostics.has_errors() {
            continue;
        }
        let all_unit_files: Vec<FileId> = analysis
            .loaded
            .modules
            .iter()
            .filter(|m| !matches!(m.role, Role::Std | Role::Platform))
            .map(|m| m.file)
            .collect();
        let files: Vec<FileId> = all_unit_files
            .iter()
            .copied()
            .filter(|f| verified_files.insert(*f))
            .collect();
        let mut unit_diags = Diagnostics::new();
        let r = run_verify(
            &analysis.checked,
            &files,
            vcache.as_mut(),
            &mut untrusted_callees,
            &mut unit_diags,
        );
        let unit_failed = unit_diags.has_errors() || r.has_unproved();
        all_diags.extend(unit_diags.items);
        report.extend(r);
        match (args.flags.lean, unit_failed) {
            (true, false) => {
                let mut lean_diags = Diagnostics::new();
                let lean_report = run_lean_export(
                    &session.workspace,
                    unit.target,
                    &analysis.checked,
                    &all_unit_files,
                    &mut audited_proof_targets,
                    &mut lean_diags,
                );
                all_diags.extend(lean_diags.items);
                report.extend(lean_report);
            }
            _ => {}
        }
    }

    if let Some(cache) = &vcache {
        let _ = cache.save(&cache_path);
    }

    if args.flags.json {
        match (all_diags.has_errors(), report.has_unproved()) {
            (true, false) => {
                let _ = session.print(&all_diags);
            }
            _ => {}
        }
        let json = report.to_json(|span| {
            let file = session.map.get(span.file);
            let (line, col) = file.line_col(span.start);
            (file.name.clone(), line, col)
        });
        let _ = std::io::Write::write_all(&mut std::io::stdout(), json.as_bytes());
        let failed = !matches!(
            (all_diags.has_errors(), report.has_unproved()),
            (false, false)
        );
        return i32::from(failed);
    }

    let printed_err = session.print(&all_diags);
    let failed = !matches!((printed_err, report.has_unproved()), (false, false));
    i32::from(failed)
}

fn run_verify(
    checked: &buri_semantics::compiler::semantics::resolve::Checked,
    files: &[FileId],
    cache: Option<&mut VerifyCache>,
    untrusted: &mut HashSet<(FileId, String)>,
    diagnostics: &mut Diagnostics,
) -> VerificationReport {
    match cache {
        Some(c) => buri_verify::verify_files_cached_with_untrusted(
            checked,
            files,
            c,
            untrusted,
            diagnostics,
        ),
        None => buri_verify::verify_files_with_untrusted(checked, files, untrusted, diagnostics),
    }
}

enum LakeOutcome {
    Ok,
    Unavailable(String),
    Failed(String),
}

fn run_lake_audit(dir: &Path) -> LakeOutcome {
    match Command::new("lake")
        .arg("build")
        .arg("Audit")
        .current_dir(dir)
        .output()
    {
        Ok(out) => match out.status.success() {
            true => LakeOutcome::Ok,
            false => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stdout = String::from_utf8_lossy(&out.stdout);
                LakeOutcome::Failed(format!("{stdout}\n{stderr}"))
            }
        },
        Err(err) => match err.kind() == ErrorKind::NotFound {
            true => LakeOutcome::Unavailable(err.to_string()),
            false => LakeOutcome::Failed(err.to_string()),
        },
    }
}

fn is_valid_lean_ident(segment: &str) -> bool {
    let mut chars = segment.chars();
    let first = match chars.next() {
        Some(c) => c,
        None => return false,
    };
    match matches!(first, 'a'..='z' | 'A'..='Z' | '_') {
        true => chars.all(|c| matches!(c, 'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '\'')),
        false => false,
    }
}

/// Validate a relative proof source path from `BUILD.buri` and derive its Lean
/// module name (e.g. `sub/Helper.lean` -> `("sub.Helper", "sub")`).
fn validate_proof_source_rel(rel: &str) -> Result<(String, String), String> {
    match rel {
        "BuriModel.lean" | "Audit.lean" | "lakefile.lean" => {
            return Err(format!(
                "proof source path `{rel}` collides with reserved generated Lean file"
            ));
        }
        _ => {}
    }
    let stem = match rel.strip_suffix(".lean") {
        Some(s) => s,
        None => {
            return Err(format!(
                "proof source `{rel}` must have a `.lean` extension"
            ));
        }
    };
    let segments: Vec<&str> = stem.split('/').collect();
    match (
        segments.first(),
        segments.iter().all(|s| is_valid_lean_ident(s)),
    ) {
        (Some(&first), true) => Ok((segments.join("."), first.to_string())),
        _ => Err(format!(
            "proof source `{rel}` contains an invalid Lean module path"
        )),
    }
}

fn validate_guarantee_name(name: &str) -> Result<(), String> {
    match name.split('.').all(is_valid_lean_ident) {
        true => Ok(()),
        false => Err(format!(
            "invalid Lean declaration name `{name}` in `proofs.guarantees`"
        )),
    }
}

fn run_lean_export(
    workspace: &Workspace,
    target: Option<TargetId>,
    checked: &buri_semantics::compiler::semantics::resolve::Checked,
    files: &[FileId],
    audited_proof_targets: &mut HashSet<TargetId>,
    diagnostics: &mut Diagnostics,
) -> VerificationReport {
    let mut report = VerificationReport::default();
    let program = buri_verify::lower::lower_program(checked);
    let exported = buri_verify::lean_export::export_program(&program, Some(files), diagnostics);
    if diagnostics.has_errors() {
        report.lean_audit = Some(LeanAuditReport {
            status: LeanAuditStatus::Failed,
            declarations: Vec::new(),
            sources: Vec::new(),
        });
        return report;
    }

    let target_label = target
        .map(|t| workspace.label(t))
        .unwrap_or_else(|| "<root>".to_string());
    let model_sha = hash_bytes(exported.model_lean.as_bytes());
    let manifest_sha = hash_bytes(exported.manifest_json.as_bytes());
    let mut audit_sources = vec![
        LeanAuditSource {
            package: target_label.clone(),
            path: "BuriModel.lean".to_string(),
            sha256: model_sha,
        },
        LeanAuditSource {
            package: target_label.clone(),
            path: "lean_manifest.json".to_string(),
            sha256: manifest_sha,
        },
    ];
    let mut audit_decls = Vec::new();
    let mut overall_status = LeanAuditStatus::Verified;

    let safe_prefix: String = target_label
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() {
            true => c,
            false => '_',
        })
        .collect();
    let label_hash: String = hash_bytes(target_label.as_bytes())
        .chars()
        .take(12)
        .collect();
    let safe_target_dir = format!("{safe_prefix}_{label_hash}");
    let lean_dir = crate::build::cache::dir_for(&workspace.root)
        .join("verify-lean")
        .join(safe_target_dir);
    match write_lean_files(&lean_dir, &exported) {
        Ok(()) => {}
        Err(err) => {
            diagnostics.push(
                Diagnostic::error(
                    Span::NONE,
                    format!("failed to write Lean export files: {err}"),
                )
                .with_code("verification-failed"),
            );
            report.lean_audit = Some(LeanAuditReport {
                status: LeanAuditStatus::Failed,
                declarations: audit_decls,
                sources: audit_sources,
            });
            return report;
        }
    }

    let closure_targets: Vec<TargetId> = match target {
        Some(t) => workspace.closure(t),
        None => Vec::new(),
    };
    let has_proof_blocks = closure_targets
        .iter()
        .any(|tid| match workspace.rule(*tid) {
            Rule::Library(lib) => lib.proofs.is_some(),
            _ => false,
        });

    // 1. Audit generated theorems in `BuriModel.lean` (or fail closed if both
    //    generated theorems and declared `proofs` blocks are empty).
    let run_root_audit = !matches!(
        (exported.theorems.is_empty(), has_proof_blocks),
        (true, true)
    );
    if run_root_audit {
        let root_status = match run_lake_audit(&lean_dir) {
            LakeOutcome::Ok => ObligationStatus::Proved,
            LakeOutcome::Unavailable(err) => {
                overall_status = LeanAuditStatus::LeanUnavailable;
                diagnostics.push(
                    Diagnostic::error(
                        Span::NONE,
                        format!(
                            "Lean 4 export succeeded, but `lake` is unavailable ({err}); verification did not run and requested guarantees are NOT verified"
                        ),
                    )
                    .with_code("verification-failed"),
                );
                ObligationStatus::Unknown
            }
            LakeOutcome::Failed(msg) => {
                overall_status = LeanAuditStatus::Failed;
                diagnostics.push(
                    Diagnostic::error(
                        Span::NONE,
                        format!("Lean 4 verification (`lake build Audit`) failed:\n{msg}"),
                    )
                    .with_code("verification-failed"),
                );
                ObligationStatus::Refuted
            }
        };
        for thm in &exported.theorems {
            audit_decls.push(LeanAuditDeclaration {
                package: target_label.clone(),
                name: thm.clone(),
                kind: "lean_theorem",
                status: root_status,
            });
            report.obligations.push(ObligationRecord {
                item: target_label.clone(),
                kind: "lean_theorem",
                label: thm.clone(),
                engine: "lean",
                status: root_status,
                executability: Executability::ProofOnly,
                span: Span::NONE,
                counterexample: None,
                assumptions: Vec::new(),
            });
        }
    }

    // 2. Compile and strictly audit every `proofs { sources, guarantees }` block
    //    in the target's dependency closure, isolated per package so colliding
    //    local filenames or namespaces across packages never interfere.
    for tid in closure_targets {
        match audited_proof_targets.insert(tid) {
            true => {}
            false => continue,
        }
        let lib = match workspace.rule(tid) {
            Rule::Library(lib) => lib,
            _ => continue,
        };
        let proofs = match &lib.proofs {
            Some(proofs) => proofs,
            None => continue,
        };
        let pkg = workspace.package(tid.package);
        let pkg_label = pkg.label();
        let pkg_dir = pkg.dir.as_path();

        let mut pkg_failed = false;
        let mut staged_sources: Vec<(String, Vec<u8>)> = Vec::new();
        let mut module_imports: Vec<String> = Vec::new();
        let mut root_libs: BTreeSet<String> = BTreeSet::new();

        for src in &proofs.sources {
            let (module_name, root_lib) = match validate_proof_source_rel(&src.value) {
                Ok(parsed) => parsed,
                Err(msg) => {
                    pkg_failed = true;
                    diagnostics
                        .push(Diagnostic::error(src.span, msg).with_code("verification-failed"));
                    continue;
                }
            };
            let full_path = pkg_dir.join(&src.value);
            match std::fs::read(&full_path) {
                Ok(bytes) => {
                    audit_sources.push(LeanAuditSource {
                        package: pkg_label.clone(),
                        path: src.value.clone(),
                        sha256: hash_bytes(&bytes),
                    });
                    module_imports.push(module_name);
                    root_libs.insert(root_lib);
                    staged_sources.push((src.value.clone(), bytes));
                }
                Err(err) => {
                    pkg_failed = true;
                    diagnostics.push(
                        Diagnostic::error(
                            src.span,
                            format!(
                                "failed to read Lean proof source `{}` in `{pkg_label}`: {err}",
                                src.value
                            ),
                        )
                        .with_code("verification-failed"),
                    );
                }
            }
        }

        let mut guarantee_names: Vec<String> = Vec::new();
        for g in &proofs.guarantees {
            match validate_guarantee_name(&g.value) {
                Ok(()) => guarantee_names.push(g.value.clone()),
                Err(msg) => {
                    pkg_failed = true;
                    diagnostics
                        .push(Diagnostic::error(g.span, msg).with_code("verification-failed"));
                }
            }
        }

        let pkg_status = match pkg_failed {
            true => {
                overall_status = LeanAuditStatus::Failed;
                ObligationStatus::Refuted
            }
            false => {
                let pkg_hash = hash_bytes(pkg_label.as_bytes());
                let pkg_dir_name = pkg_hash.get(..16).unwrap_or(&pkg_hash);
                let pkg_lean_dir = lean_dir.join("packages").join(pkg_dir_name);
                let pkg_audit_lean = buri_verify::lean_export::build_audit_lean_for_modules(
                    &module_imports,
                    &guarantee_names,
                );
                let mut lakefile = String::from(
                    "import Lake\nopen Lake DSL\npackage buri_verify\nlean_lib BuriModel\n",
                );
                for root_lib in &root_libs {
                    lakefile.push_str("lean_lib ");
                    lakefile.push_str(root_lib);
                    lakefile.push('\n');
                }
                lakefile.push_str("lean_lib Audit\n");

                match write_package_lean_files(
                    &pkg_lean_dir,
                    &exported.model_lean,
                    &exported.manifest_json,
                    &staged_sources,
                    &pkg_audit_lean,
                    &lakefile,
                ) {
                    Err(err) => {
                        overall_status = LeanAuditStatus::Failed;
                        diagnostics.push(
                            Diagnostic::error(
                                proofs.span,
                                format!(
                                    "failed to stage Lean proof files for `{pkg_label}`: {err}"
                                ),
                            )
                            .with_code("verification-failed"),
                        );
                        ObligationStatus::Refuted
                    }
                    Ok(()) => match run_lake_audit(&pkg_lean_dir) {
                        LakeOutcome::Ok => ObligationStatus::Proved,
                        LakeOutcome::Unavailable(err) => {
                            match overall_status {
                                LeanAuditStatus::Verified => {
                                    overall_status = LeanAuditStatus::LeanUnavailable;
                                }
                                LeanAuditStatus::LeanUnavailable | LeanAuditStatus::Failed => {}
                            }
                            diagnostics.push(
                                Diagnostic::error(
                                    proofs.span,
                                    format!(
                                        "Lean 4 export succeeded for `{pkg_label}`, but `lake` is unavailable ({err}); declared guarantees are NOT verified"
                                    ),
                                )
                                .with_code("verification-failed"),
                            );
                            ObligationStatus::Unknown
                        }
                        LakeOutcome::Failed(msg) => {
                            overall_status = LeanAuditStatus::Failed;
                            diagnostics.push(
                                Diagnostic::error(
                                    proofs.span,
                                    format!(
                                        "Lean 4 guarantee audit failed for `{pkg_label}`:\n{msg}"
                                    ),
                                )
                                .with_code("verification-failed"),
                            );
                            ObligationStatus::Refuted
                        }
                    },
                }
            }
        };

        for g in &proofs.guarantees {
            audit_decls.push(LeanAuditDeclaration {
                package: pkg_label.clone(),
                name: g.value.clone(),
                kind: "guarantee",
                status: pkg_status,
            });
            report.obligations.push(ObligationRecord {
                item: pkg_label.clone(),
                kind: "guarantee",
                label: g.value.clone(),
                engine: "lean",
                status: pkg_status,
                executability: Executability::ProofOnly,
                span: g.span,
                counterexample: None,
                assumptions: Vec::new(),
            });
        }
    }

    report.lean_audit = Some(LeanAuditReport {
        status: overall_status,
        declarations: audit_decls,
        sources: audit_sources,
    });
    report
}

fn write_lean_files(
    lean_dir: &Path,
    exported: &buri_verify::lean_export::LeanExport,
) -> std::io::Result<()> {
    std::fs::create_dir_all(lean_dir)?;
    let write_files = [
        ("BuriModel.lean", exported.model_lean.as_str()),
        ("Audit.lean", exported.audit_lean.as_str()),
        ("lean_manifest.json", exported.manifest_json.as_str()),
        (
            "lakefile.lean",
            "import Lake\nopen Lake DSL\npackage buri_verify\nlean_lib BuriModel\nlean_lib Audit\n",
        ),
    ];
    for (name, content) in write_files {
        std::fs::write(lean_dir.join(name), content)?;
    }
    Ok(())
}

fn write_package_lean_files(
    pkg_lean_dir: &Path,
    model_lean: &str,
    manifest_json: &str,
    staged_sources: &[(String, Vec<u8>)],
    audit_lean: &str,
    lakefile: &str,
) -> std::io::Result<()> {
    std::fs::create_dir_all(pkg_lean_dir)?;
    std::fs::write(pkg_lean_dir.join("BuriModel.lean"), model_lean)?;
    std::fs::write(pkg_lean_dir.join("lean_manifest.json"), manifest_json)?;
    for (rel, bytes) in staged_sources {
        let dest = pkg_lean_dir.join(rel);
        match dest.parent() {
            Some(parent) => std::fs::create_dir_all(parent)?,
            None => {}
        }
        std::fs::write(dest, bytes)?;
    }
    std::fs::write(pkg_lean_dir.join("Audit.lean"), audit_lean)?;
    std::fs::write(pkg_lean_dir.join("lakefile.lean"), lakefile)?;
    Ok(())
}
