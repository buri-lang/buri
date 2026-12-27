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
            let vp = verify::verify_files_with_cache(
                &analysis.checked,
                &files,
                vcache.as_ref(),
                &mut all_diags,
            );
            report.extend(vp.report);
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
