//! What a step of a loop costs in a dev build that `buri build` made,
//! counted rather than timed: the helpers the step-cost tests share.

use crate::collection_costs::measured;
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// `source` as the one file of a program `buri build` builds in dev mode: the
/// directory, which goes when the test passes, and the binary in it.
pub fn dev_built(name: &str, source: &str) -> (crate::sweep::Owned, PathBuf) {
    let dir = crate::sweep::owned("dev-steps", name);
    std::fs::create_dir_all(dir.join("prog")).unwrap();
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::write(
        dir.join("prog/BUILD.buri"),
        "binary {\n    outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("prog/main.buri"), source).unwrap();
    let ran = ran_command(
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&dir)
            .args(["build", "--color=never", "//prog"])
            .env_remove("BURI_LINKER"),
    );
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    // The one platform directory under `.buri/out/native`: the host's.
    let native = dir.join(".buri/out/native");
    let host = std::fs::read_dir(&native).unwrap().next().unwrap().unwrap();
    let binary = host.path().join("prog/prog");
    (dir, binary)
}

/// Runs `binary` with `k` for a few small `k`, and then for each of `steps`,
/// checking every answer against `answer` with and without the heap check.
/// Answers what a step costs between the two counts of `steps`, in
/// instructions, where the host can count them.
pub fn dev_step_cost(
    binary: &PathBuf,
    steps: (u64, u64),
    answer: fn(u64) -> String,
) -> Option<f64> {
    let run = |k: u64| {
        let arg = k.to_string();
        let (ran, count) = measured(binary, &[&arg]);
        let checked = ran_command(heap_checked(Command::new(binary).arg(&arg)));
        for r in [&ran, &checked] {
            assert_eq!(r.status, 0, "{k}: {}", r.stderr);
            assert_eq!(r.stdout, answer(k), "{k}: {}", r.stderr);
        }
        count
    };
    for k in [0, 1, 2, 100] {
        run(k);
    }
    // Under Valgrind, instruction counters are never read and k=100 already
    // exercises the loop under memcheck + heap_check.
    if crate::valgrind::asked() {
        return None;
    }
    let (fewer, more) = steps;
    let n = run(fewer).zip(run(more)).map(|(a, b)| b.saturating_sub(a));
    n.map(|n| n as f64 / (more - fewer) as f64)
}
