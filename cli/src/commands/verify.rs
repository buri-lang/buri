//! `buri verify`: run static contract and invariant verification on targets.

use crate::build::session;
use crate::commands::arguments;
use crate::compiler::driver::{self, Checking};
use crate::compiler::modules::Unit;
use crate::compiler::verify;
use crate::diagnostics::{Diagnostics, FileId};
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
    if units.is_empty() {
        return 0;
    }

    let mut all_diags = Diagnostics::new();
    let mut verified_files: HashSet<FileId> = HashSet::new();

    if let Some(shared) = driver::shared(
        &session.workspace,
        &mut session.map,
        &mut session.parsed,
        &units,
        Checking::Repository,
    ) {
        for share in shared.shares.values() {
            all_diags.extend(share.reported.iter().cloned());
        }
        if !all_diags.has_errors() {
            let mut files: Vec<FileId> = Vec::new();
            for m in &shared.analysis.loaded.modules {
                if m.disk.is_some() && verified_files.insert(m.file) {
                    files.push(m.file);
                }
            }
            let _ = verify::verify_files(&shared.analysis.checked, &files, &mut all_diags);
        }
    } else {
        for unit in &units {
            let analysis = driver::analyze(
                Some(&session.workspace),
                &mut session.map,
                &mut session.parsed,
                unit,
            );
            all_diags.extend(analysis.diagnostics.items);
            if !all_diags.has_errors() {
                let mut files: Vec<FileId> = Vec::new();
                for m in &analysis.loaded.modules {
                    if m.disk.is_some() && verified_files.insert(m.file) {
                        files.push(m.file);
                    }
                }
                if !files.is_empty() {
                    let _ = verify::verify_files(&analysis.checked, &files, &mut all_diags);
                }
            }
        }
    }

    if session.print(&all_diags) {
        1
    } else {
        0
    }
}
