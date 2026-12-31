//! `buri verify`: run static contract, invariant, durability, and refinement
//! verification on targets, with optional `--json` reporting and `--lean`
//! Lean 4 export + axiom audit.

use std::collections::HashSet;
use std::process::Command;

use buri_verify::cache::VerifyCache;
use buri_verify::report::VerificationReport;

use crate::build::session;
use crate::commands::arguments;
use crate::compiler::driver::{self, Checking};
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
    let mut report = VerificationReport::default();

    let cache_path = crate::build::cache::dir_for(&session.workspace.root)
        .join("verify")
        .join("closed-ir.cache");
    let mut vcache = if args.flags.force {
        None
    } else {
        Some(VerifyCache::load(&cache_path))
    };

    if let Some(shared) = driver::shared(
        &session.workspace,
        &mut session.map,
        &mut session.parsed,
        &units,
        Checking::Repository,
    ) {
        let mut files: Vec<FileId> = Vec::new();
        for share in shared.shares.values() {
            all_diags.extend(share.reported.iter().cloned());
            if share.reported.iter().any(Diagnostic::is_error) {
                continue;
            }
            for m in shared.analysis.loaded.modules.iter() {
                if *share.holds.get(m.id)
                    && !matches!(m.role, Role::Std | Role::Platform)
                    && verified_files.insert(m.file)
                {
                    files.push(m.file);
                }
            }
        }
        let r = run_verify(
            &shared.analysis.checked,
            &files,
            vcache.as_mut(),
            &mut all_diags,
        );
        report.extend(r);
        if args.flags.lean && !all_diags.has_errors() {
            run_lean_export(
                &session.workspace.root,
                &shared.analysis.checked,
                &files,
                &mut all_diags,
            );
        }
    } else {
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
            let files: Vec<FileId> = analysis
                .loaded
                .modules
                .iter()
                .filter(|m| {
                    !matches!(m.role, Role::Std | Role::Platform) && verified_files.insert(m.file)
                })
                .map(|m| m.file)
                .collect();
            let r = run_verify(&analysis.checked, &files, vcache.as_mut(), &mut all_diags);
            report.extend(r);
            if args.flags.lean && !all_diags.has_errors() {
                run_lean_export(
                    &session.workspace.root,
                    &analysis.checked,
                    &files,
                    &mut all_diags,
                );
            }
        }
    }

    if let Some(cache) = &vcache {
        let _ = cache.save(&cache_path);
    }

    if args.flags.json {
        if all_diags.has_errors() && report.obligations.is_empty() {
            let _ = session.print(&all_diags);
        }
        let json = report.to_json(|span| {
            let file = session.map.get(span.file);
            let (line, col) = file.line_col(span.start);
            (file.name.clone(), line, col)
        });
        let _ = std::io::Write::write_all(&mut std::io::stdout(), json.as_bytes());
        return i32::from(all_diags.has_errors());
    }

    i32::from(session.print(&all_diags))
}

fn run_verify(
    checked: &buri_semantics::compiler::semantics::resolve::Checked,
    files: &[FileId],
    cache: Option<&mut VerifyCache>,
    diagnostics: &mut Diagnostics,
) -> VerificationReport {
    match cache {
        Some(c) => buri_verify::verify_files_cached(checked, files, c, diagnostics),
        None => buri_verify::verify_files(checked, files, diagnostics),
    }
}

fn run_lean_export(
    workspace_root: &std::path::Path,
    checked: &buri_semantics::compiler::semantics::resolve::Checked,
    files: &[FileId],
    diagnostics: &mut Diagnostics,
) {
    let program = buri_verify::lower::lower_program(checked);
    let exported = buri_verify::lean_export::export_program(&program, Some(files), diagnostics);
    if diagnostics.has_errors() {
        return;
    }

    let lean_dir = crate::build::cache::dir_for(workspace_root).join("verify-lean");
    if let Err(err) = std::fs::create_dir_all(&lean_dir) {
        diagnostics.push(
            Diagnostic::error(
                Span::NONE,
                format!("failed to create Lean export directory: {err}"),
            )
            .with_code("verification-failed"),
        );
        return;
    }
    let write_files = [
        ("BuriModel.lean", exported.model_lean.as_str()),
        ("Audit.lean", exported.audit_lean.as_str()),
        (
            "lakefile.lean",
            "import Lake\nopen Lake DSL\npackage buri_verify\nlean_lib BuriModel\nlean_lib Audit\n",
        ),
    ];
    for (name, content) in write_files {
        if let Err(err) = std::fs::write(lean_dir.join(name), content) {
            diagnostics.push(
                Diagnostic::error(Span::NONE, format!("failed to write `{name}`: {err}"))
                    .with_code("verification-failed"),
            );
            return;
        }
    }

    match Command::new("lake")
        .arg("build")
        .arg("Audit")
        .current_dir(&lean_dir)
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            diagnostics.push(
                Diagnostic::error(
                    Span::NONE,
                    format!("Lean 4 verification (`lake build Audit`) failed:\n{stdout}\n{stderr}"),
                )
                .with_code("verification-failed"),
            );
        }
        Err(err) => {
            diagnostics.push(
                Diagnostic::error(
                    Span::NONE,
                    format!("failed to invoke `lake` for `--lean` verification: {err}"),
                )
                .with_code("verification-failed"),
            );
        }
    }
}
