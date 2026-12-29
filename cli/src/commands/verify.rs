//! `buri verify`: run static contract and invariant verification on targets.

use crate::build::session;
use crate::commands::arguments;
use crate::compiler::driver::{self, Checking};
use crate::compiler::modules::{Role, Unit};
use crate::compiler::verify;
use crate::diagnostics::{Diagnostic, Diagnostics, FileId};
use std::collections::HashSet;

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
    let mut report = verify::report::VerificationReport::default();
    let vcache = (!args.flags.force).then(|| {
        let dir = crate::build::cache::dir_for(&session.workspace.root).join("verify");
        let id = crate::build::cache::running_exe_identity()
            .unwrap_or(arguments::VERSION)
            .to_string();
        verify::cache::VerifyCache::new(dir, id)
    });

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
        let vp = verify::verify_files_with_cache(
            &shared.analysis.checked,
            &files,
            vcache.as_ref(),
            &mut all_diags,
        );
        report.extend(vp.report);
        if args.flags.lean && !all_diags.has_errors() {
            // Scope each package's Lean export to its own production modules
            // and dependencies (#899, #906).
            let mut per_pkg_files: std::collections::BTreeMap<
                crate::build::workspace::PackageId,
                Vec<FileId>,
            > = std::collections::BTreeMap::new();
            for (&(target, _), share) in &shared.shares {
                if share.reported.iter().any(Diagnostic::is_error) {
                    continue;
                }
                let entry = per_pkg_files.entry(target.package).or_default();
                let mut seen: HashSet<FileId> = entry.iter().copied().collect();
                for m in shared.analysis.loaded.modules.iter() {
                    if *share.holds.get(m.id)
                        && !matches!(m.role, Role::Std | Role::Platform)
                        && !m.role.is_test_context()
                        && seen.insert(m.file)
                    {
                        entry.push(m.file);
                    }
                }
            }
            for (pid, pkg_files) in per_pkg_files {
                run_lean_verification_for_package(
                    &session.workspace,
                    pid,
                    &shared.analysis.checked,
                    &pkg_files,
                    &mut all_diags,
                );
            }
        }
    } else {
        let mut lean_verified_pkgs: HashSet<crate::build::workspace::PackageId> = HashSet::new();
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
            let vp = verify::verify_files_with_cache(
                &analysis.checked,
                &files,
                vcache.as_ref(),
                &mut all_diags,
            );
            report.extend(vp.report);
            if args.flags.lean && !all_diags.has_errors() {
                if let Some(target) = unit.target {
                    if lean_verified_pkgs.insert(target.package) {
                        let mut seen = HashSet::new();
                        let pkg_files: Vec<FileId> = analysis
                            .loaded
                            .modules
                            .iter()
                            .filter(|m| {
                                !matches!(m.role, Role::Std | Role::Platform)
                                    && !m.role.is_test_context()
                                    && seen.insert(m.file)
                            })
                            .map(|m| m.file)
                            .collect();
                        run_lean_verification_for_package(
                            &session.workspace,
                            target.package,
                            &analysis.checked,
                            &pkg_files,
                            &mut all_diags,
                        );
                    }
                }
            }
        }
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

    if session.print(&all_diags) {
        1
    } else {
        0
    }
}

fn run_lean_verification_for_package(
    workspace: &crate::build::workspace::Workspace,
    pid: crate::build::workspace::PackageId,
    checked: &crate::compiler::semantics::resolve::Checked,
    files: &[FileId],
    diags: &mut Diagnostics,
) {
    let cache_root = crate::build::cache::dir_for(&workspace.root);
    let pkg = workspace.package(pid);
    let Some(proofs) = pkg.build.library().and_then(|l| l.proofs.as_ref()) else {
        return;
    };
    let pkg_slug = format!("pkg_{}", pkg.path.replace('/', "_"));
    let out_dir = cache_root.join("lean").join(&pkg_slug);
    let _ = std::fs::create_dir_all(&out_dir);

    let mut proof_modules = Vec::new();
    let mut proof_contents: Vec<(String, String)> = Vec::new();
    for src in &proofs.sources {
        let src_path = pkg.dir.join(&src.value);
        let stem = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("proof");
        let mod_name = format!("Proof_{stem}");
        let body = match std::fs::read_to_string(&src_path) {
            Ok(body) => body,
            Err(err) => {
                let mut d = Diagnostic::templated("verification-failed", src.span);
                d.bind(
                    "obligation",
                    format!(
                        "Lean 4 proof source `{}` for `{}` could not be read: {err}",
                        src.value,
                        pkg.label()
                    ),
                );
                diags.items.push(d);
                return;
            }
        };
        proof_modules.push(mod_name.clone());
        proof_contents.push((mod_name, body));
    }

    let guarantees: Vec<String> = proofs.guarantees.iter().map(|g| g.value.clone()).collect();
    let exported = match verify::lean_export::export_package(
        checked,
        &pkg_slug,
        files,
        &proof_modules,
        &guarantees,
    ) {
        Ok(exported) => exported,
        Err(errs) => {
            for err in errs {
                let mut d = Diagnostic::templated("verification-failed", err.span);
                d.bind("obligation", err.message);
                diags.items.push(d);
            }
            return;
        }
    };

    for (mod_name, body) in &proof_contents {
        let _ = std::fs::write(out_dir.join(format!("{mod_name}.lean")), body);
    }
    let _ = std::fs::write(out_dir.join("lakefile.toml"), &exported.lakefile_toml);
    let _ = std::fs::write(out_dir.join("BuriStd.lean"), &exported.buri_std_lean);
    let _ = std::fs::write(out_dir.join("Generated.lean"), &exported.generated_lean);
    let _ = std::fs::write(out_dir.join("Audit.lean"), &exported.audit_lean);

    // Run `lake build` to check all proofs and audit guarantees. Missing
    // `lake` MUST fail verification explicitly (#881).
    match std::process::Command::new("lake")
        .arg("build")
        .current_dir(&out_dir)
        .output()
    {
        Ok(out) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if !out.status.success() || verify::lean_export::output_has_disallowed_axioms(&combined)
            {
                let mut d = Diagnostic::templated("verification-failed", proofs.span);
                d.bind(
                    "obligation",
                    format!(
                        "Lean 4 proof verification failed for `{}`: {}",
                        pkg.label(),
                        combined.trim()
                    ),
                );
                diags.items.push(d);
            } else {
                // Write a trusted content-addressed proof receipt covering all
                // generated files, proof source modules, and guarantees (#907).
                let receipt_dir = cache_root.join("verify").join("receipts");
                let _ = std::fs::create_dir_all(&receipt_dir);
                let mut h = crate::build::cache::Sha256::new();
                let mut hash_field = |tag: &str, data: &[u8]| {
                    h.update(tag.as_bytes());
                    h.update(&(data.len() as u64).to_le_bytes());
                    h.update(data);
                };
                hash_field("pkg", pkg_slug.as_bytes());
                hash_field("lakefile", exported.lakefile_toml.as_bytes());
                hash_field("buri_std", exported.buri_std_lean.as_bytes());
                hash_field("generated", exported.generated_lean.as_bytes());
                hash_field("audit", exported.audit_lean.as_bytes());
                for (mod_name, body) in &proof_contents {
                    hash_field("proof_mod", mod_name.as_bytes());
                    hash_field("proof_body", body.as_bytes());
                }
                for g in &guarantees {
                    hash_field("guarantee", g.as_bytes());
                }
                let digest = h.finish();
                let _ = std::fs::write(
                    receipt_dir.join(format!("{digest}.receipt")),
                    format!("verified:{pkg_slug}\nguarantees:{}\n", guarantees.join(",")),
                );
            }
        }
        Err(err) => {
            let mut d = Diagnostic::templated("verification-failed", proofs.span);
            d.bind(
                "obligation",
                format!(
                    "Lean 4 proof verification failed for `{}`: `lake` executable is unavailable ({err}); install Lean 4 / Lake and ensure `lake` is on PATH",
                    pkg.label()
                ),
            );
            diags.items.push(d);
        }
    }
}
