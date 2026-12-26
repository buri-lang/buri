#![no_main]

use buri::build::actions;
use buri::build::buildfile::Platform;
use buri::compiler::backend::{self, Options, Profile, Target};
use buri::compiler::driver;
use buri::compiler::middle::{self, lower, monomorphize};
use buri::compiler::modules::Role;
use buri::diagnostics::{Diagnostics, SourceMap};
use libfuzzer_sys::fuzz_target;

// Coverage-guided fuzz target for the full compilation pipeline:
// arbitrary bytes -> front-end (with `semantics::cert`) -> monomorphize ->
// middle-end (with `middle::cert` + verified `decision` pass) ->
// JS codegen AND native SSA IR lowering (with always-on `ir::verify` and
// `verify_rc_borrows`).
fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if input.len() > 16 * 1024 {
        return;
    }

    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", input, Role::Entry);
    if analysis.diagnostics.has_errors() {
        return;
    }
    let Some(entry) = analysis.started("main", "main") else {
        return;
    };
    let paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();

    // 1. JS middle-end + codegen path.
    let mut js_diags = Diagnostics::new();
    let mut js_prog = monomorphize::run(
        &analysis.checked,
        paths.clone(),
        &mut js_diags,
        monomorphize::Roots::Main(&entry),
    );
    if !js_diags.has_errors() {
        actions::prepare_for_js(&mut js_prog);
        let target = Target {
            platform: Platform::Js,
            arch: None,
        };
        let opts = Options {
            profile: Profile::Debug,
            target,
        };
        if let Ok(mut js_backend) = backend::select(target, Profile::Debug) {
            let _ = js_backend.emit(&js_prog, &analysis.checked.tables, &opts);
        }
    }

    // 2. Native middle-end + SSA IR lowering + always-on `ir::verify` + `verify_rc_borrows`.
    let mut native_diags = Diagnostics::new();
    let mut native_prog = monomorphize::run(
        &analysis.checked,
        paths,
        &mut native_diags,
        monomorphize::Roots::Main(&entry),
    );
    if !native_diags.has_errors() {
        let planned = middle::native(&mut native_prog);
        let plan = planned.plan(&native_prog, &|_| true);
        let _ir = lower::run_with(
            &native_prog,
            &analysis.checked.tables,
            &plan,
            lower::units(&native_prog),
        );
    }
});
