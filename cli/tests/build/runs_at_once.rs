//! `buri run` of one program from many processes at once: each runs the whole
//! program, never a module another run is still writing.
use crate::harness::*;

/// Prints its own size, so a run that read part of the module says so.
fn source() -> String {
    let filler = "x".repeat(4_000_000);
    format!(
        r#"from "core/io" import * as io;
from "node" import {{ NodeHost }};
from "platform/effect" import {{ Allocator, Stdout }};

export fn main(host: NodeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let filler = "{filler}";
    io.println(ctx, "${{filler.length()}}").mapErr(fn(_e) => "could not write")
}}
"#
    )
}

#[test]
fn runs_of_one_program_at_once_each_run_all_of_it() {
    let scratch = Scratch::repo("runs-at-once");
    scratch.write(
        "cmd/big/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write("cmd/big/main.buri", &source());
    scratch.run(&["build", "//cmd/big"]).ok();
    for _ in 0..10 {
        std::thread::scope(|s| {
            let runs: Vec<_> = (0..24)
                .map(|_| s.spawn(|| scratch.run(&["run", "//cmd/big"])))
                .collect();
            for run in runs {
                let run = run.join().unwrap();
                run.ok();
                assert_eq!(run.stdout, "4000000\n", "{}", run.stderr);
            }
        });
    }
}
