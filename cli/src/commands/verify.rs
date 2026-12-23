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
    let mut all_diags = Diagnostics::new();
    let mut verified_files: HashSet<FileId> = HashSet::new();
    let mut verify_modules = |analysis: &driver::Analysis, diags: &mut Diagnostics| {
        if diags.has_errors() {
            return;
        }
        let files: Vec<FileId> = analysis
            .loaded
            .modules
            .iter()
            .filter(|m| m.disk.is_some() && verified_files.insert(m.file))
            .map(|m| m.file)
            .collect();
        let _ = verify::verify_files(&analysis.checked, &files, diags);
    };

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
        verify_modules(&shared.analysis, &mut all_diags);
    } else {
        for unit in &units {
            let analysis = driver::analyze(
                Some(&session.workspace),
                &mut session.map,
                &mut session.parsed,
                unit,
            );
            all_diags.extend(analysis.diagnostics.items.iter().cloned());
            verify_modules(&analysis, &mut all_diags);
        }
    }

    if session.print(&all_diags) {
        1
    } else {
        0
    }
}
