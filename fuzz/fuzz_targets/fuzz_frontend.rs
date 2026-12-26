#![no_main]

use buri::compiler::driver;
use buri::compiler::modules::Role;
use buri::diagnostics::SourceMap;
use buri::formatting;
use libfuzzer_sys::fuzz_target;

// Coverage-guided fuzz target for the front-end pipeline:
// arbitrary UTF-8 bytes -> lex -> parse -> resolve -> HM inference ->
// exhaustiveness -> always-on `semantics::cert` -> formatter fixed-point.
//
// Invariant: no input may panic, overflow the stack, trigger an ICE, or break
// formatter idempotence on inputs that parse cleanly.
fuzz_target!(|data: &[u8]| {
    let Ok(input) = std::str::from_utf8(data) else {
        return;
    };
    if input.len() > 16 * 1024 {
        return;
    }

    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", input, Role::Entry);

    // If parsing succeeded cleanly, formatting must be a fixed point.
    if !analysis.diagnostics.has_errors() {
        if let Some(formatted_once) = formatting::source(input) {
            if let Some(formatted_twice) = formatting::source(&formatted_once) {
                assert_eq!(
                    formatted_once, formatted_twice,
                    "formatter is not a fixed point"
                );
            }
        }
    }
});
