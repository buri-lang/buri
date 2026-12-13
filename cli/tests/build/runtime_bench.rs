//! The runtime benchmark suite, `cli/benches/runtime`. Its harness measures
//! each program at full size against C, Rust, Zig, Go and Roc; here each Buri
//! program is shrunk by its `small.txt` and must still build and print its
//! recorded `small-output.txt`.
use crate::harness::*;
use std::path::Path;
use std::process::Command;

/// The suite's programs: each directory with an `info.json`, by name.
fn programs(suite: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(suite)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().join("info.json").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The `(old, new)` text pairs of a `small.txt`: a `-` line, then its `+`
/// line.
fn substitutions(program: &str, text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines.len().is_multiple_of(2) && !lines.is_empty(),
        "{program}/small.txt: expected `-` and `+` lines in pairs"
    );
    lines
        .chunks(2)
        .map(
            |pair| match (pair[0].strip_prefix('-'), pair[1].strip_prefix('+')) {
                (Some(old), Some(new)) => (old.to_string(), new.to_string()),
                _ => panic!("{program}/small.txt: {pair:?} is not a `-` line and a `+` line"),
            },
        )
        .collect()
}

/// **Each program builds and prints its recorded answer at a small size**,
/// from one debug build of the whole suite, harness included.
#[test]
fn each_program_prints_its_answer_at_a_small_size() {
    let suite = repo_root().join("cli/benches/runtime");
    let scratch = Scratch::copy_of("runtime-bench", &suite);
    let names = programs(&suite);
    for name in &names {
        let small = std::fs::read_to_string(suite.join(name).join("small.txt"))
            .unwrap_or_else(|_| panic!("{name} has no small.txt"));
        let main = format!("{name}/main.buri");
        for (old, new) in substitutions(name, &small) {
            let text = scratch.read(&main);
            assert_eq!(
                text.matches(old.as_str()).count(),
                1,
                "{name}/small.txt: {old:?} must appear exactly once in main.buri"
            );
            scratch.edit(&main, &old, &new);
        }
    }
    scratch.run(&["build", "//..."]).ok();
    let native = scratch.path(".buri/out/native");
    let variant = std::fs::read_dir(&native)
        .unwrap()
        .filter_map(Result::ok)
        .next()
        .expect("a native build")
        .path();
    let mut golden = Golden::new();
    for name in &names {
        let ran = Command::new(variant.join(name).join(name))
            .output()
            .unwrap_or_else(|e| panic!("{name} didn't start: {e}"));
        assert!(
            ran.status.success(),
            "{name} failed:\n{}",
            String::from_utf8_lossy(&ran.stderr)
        );
        golden.check(
            &suite.join(name).join("small-output.txt"),
            &format!("{name}/small-output.txt"),
            &String::from_utf8_lossy(&ran.stdout),
        );
    }
    golden.finish("runtime benchmark", names.len());
}
