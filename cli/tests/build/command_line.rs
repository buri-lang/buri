//! What the command line says about how it was asked: no command at all, a
//! flag given a value it can't take, two spellings of a mode, a command or
//! subcommand misspelled, a query that names nothing, and the skills a
//! release stopped shipping.
use crate::harness::hang::Capped;
use crate::harness::*;

fn empty(name: &str) -> Scratch {
    Scratch::empty(name)
}

/// A repository with a library and a binary that depends on it.
fn graph(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/a\"]\n\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write(
        "cmd/app/main.buri",
        "from \"node\" import { NodeHost };\n\nexport fn main(_host: NodeHost): Result<(), Str> {\n    .Ok(())\n}\n",
    );
    scratch
}

/// `buri` alone is a question the usage answers, and exits 2 because nothing
/// was asked; asking for help of a command is asking, and exits 0.
#[test]
fn no_command_prints_the_usage_and_exits_2() {
    let scratch = empty("command-line-bare");
    // Run bare: the harness adds a flag to every command it runs.
    let bare = buri_command()
        .current_dir(&scratch.root)
        .capped_output()
        .expect("buri runs");
    let stdout = String::from_utf8_lossy(&bare.stdout);
    assert_eq!(bare.status.code(), Some(2), "{stdout}");
    assert!(
        stdout.contains("the toolchain for the Buri language") && stdout.contains("buri build"),
        "the usage is on stdout: {stdout}"
    );

    scratch
        .run(&["build", "--help"])
        .ok()
        .says("the toolchain for the Buri language");
}

#[test]
fn a_flag_given_a_value_it_cannot_take_is_refused() {
    let scratch = empty("command-line-flag-value");
    scratch
        .run(&["build", "--verbose=yes"])
        .exits(2)
        .says("`--verbose` takes no value");
}

#[test]
fn release_and_debug_together_are_refused() {
    let scratch = empty("command-line-modes");
    scratch
        .run(&["build", "--release", "--debug"])
        .exits(2)
        .says("`--release` and `--debug` are exclusive");
}

#[test]
fn jobs_takes_a_whole_number_from_one() {
    let scratch = empty("command-line-jobs");
    scratch
        .run(&["test", "--jobs=0"])
        .exits(2)
        .says("`--jobs` takes a whole number from 1 up, not `0`");
}

/// `doc` is the mistype an agent reaches for most, and is answered like
/// `docs`.
#[test]
fn doc_is_docs() {
    let scratch = empty("command-line-doc");
    let docs = scratch.run(&["docs", "cli", "version"]);
    docs.ok();
    let doc = scratch.run(&["doc", "cli", "version"]);
    doc.ok();
    assert_eq!(doc.stdout, docs.stdout);
    assert!(!doc.stdout.is_empty());
}

#[test]
fn a_misspelled_command_names_the_nearest_one() {
    let scratch = empty("command-line-misspelled");
    scratch
        .run(&["biuld"])
        .exits(2)
        .says("there is no command `biuld`")
        .says("did you mean `buri build`?");
}

#[test]
fn a_subcommand_nothing_resembles_names_no_nearest_one() {
    let scratch = empty("command-line-no-subcommand");
    scratch
        .run(&["add", "zzzzzzzzzzzz"])
        .exits(2)
        .says("there is no `buri add` subcommand `zzzzzzzzzzzz`")
        .silent_about("did you mean");
}

/// The nightly builds with `BURI_VERSION` set to the release, and this suite
/// with it, so there `buri version` names the release. Any other build is
/// `0.0.0-dev`.
#[test]
fn version_names_the_release_it_was_built_for() {
    let want = option_env!("BURI_VERSION").unwrap_or("0.0.0-dev");
    let run = empty("command-line-version").run(&["version"]);
    run.ok();
    assert_eq!(run.stdout, format!("buri {want}\n"));
}

#[test]
fn version_checks_the_bundled_standard_library_on_request() {
    let scratch = empty("command-line-self-check");
    scratch
        .run(&["version", "--self-check"])
        .ok()
        .says("standard library: ")
        .says(" modules checked, 0 problems");
}

/// Each query form refuses a label that names no target the same way, and a
/// query that is cut off says so.
#[test]
fn a_query_that_names_nothing_is_refused() {
    let scratch = graph("command-line-queries");
    for form in ["deps", "rdeps", "tags", "platforms", "sources"] {
        scratch
            .run(&["query", &format!("{form}(//nope)")])
            .exits(2)
            .says("error: no target `//nope`\n  = there is no directory nope\n");
    }
    scratch
        .run(&["query", "path(//lib/a, //nope)"])
        .exits(2)
        .says("error: no target `//nope`\n  = there is no directory nope\n");
    scratch
        .run(&["query", "deps(//lib/a"])
        .exits(2)
        .says("is missing its closing parenthesis");
}

/// **A label that names no target is refused in one wording by every command
/// that takes one**, saying why: no directory, or one without a build file.
#[test]
fn a_label_that_names_no_target_says_why() {
    let scratch = graph("command-line-no-target");
    scratch.write("lib/bare/lib.buri", "export fn two(): Int {\n    2\n}\n");
    let bare = "error: no target `//lib/bare`\n  = lib/bare has no BUILD.buri\n";
    let gone = "error: no target `//lib/gone`\n  = there is no directory lib/gone\n";
    for command in ["build", "test", "lint", "run"] {
        scratch.run(&[command, "//lib/bare"]).exits(2).says(bare);
        scratch.run(&[command, "//lib/gone"]).exits(2).says(gone);
    }
    scratch
        .run(&["query", "deps(//lib/bare)"])
        .exits(2)
        .says(bare);
    scratch
        .run(&["build", "//lib/gone/..."])
        .exits(2)
        .says("error: no target `//lib/gone/...`\n  = there is no directory lib/gone\n");
    scratch.run(&["build", "//lib/bare/..."]).exits(2).says(
        "error: no target `//lib/bare/...`\n  = no rule is declared in lib/bare or below it\n",
    );
}

/// A release that stops shipping a skill takes it away on the next
/// `buri add skills`, and leaves the directories that were never its own.
#[test]
fn a_skill_no_longer_shipped_is_removed() {
    let scratch = empty("command-line-retired-skill");
    scratch.write(".agents/skills/buri-retired/SKILL.md", "old\n");
    scratch.write(".agents/skills/mine/SKILL.md", "mine\n");
    scratch
        .run(&["add", "skills"])
        .ok()
        .says("removed .agents/skills/buri-retired");
    assert!(!scratch.path(".agents/skills/buri-retired").exists());
    assert_eq!(scratch.read(".agents/skills/mine/SKILL.md"), "mine\n");
}

/// A `.gitignore` the build's entries are merged into, whatever it ends in.
#[test]
fn init_merges_into_a_gitignore_without_a_final_newline() {
    let scratch = empty("command-line-init-no-newline");
    scratch.write(".gitignore", "node_modules/");
    scratch.run(&["init"]).ok().says("updated .gitignore");
    let merged = scratch.read(".gitignore");
    assert!(merged.starts_with("node_modules/\n"), "{merged}");
    assert!(merged.contains(".buri/"), "{merged}");
}

#[test]
fn init_fills_in_an_empty_gitignore() {
    let scratch = empty("command-line-init-empty-ignore");
    scratch.write(".gitignore", "");
    scratch.run(&["init"]).ok().says("updated .gitignore");
    let merged = scratch.read(".gitignore");
    assert!(!merged.starts_with('\n'), "{merged:?}");
    assert!(merged.contains(".buri/"), "{merged}");
}

/// A target that climbs out of a directory that isn't there is the
/// directory it climbs to.
#[test]
fn init_reads_a_target_that_climbs_out_of_nothing() {
    let scratch = empty("command-line-init-dotdot");
    scratch.run(&["init", "nothing/.."]).ok();
    assert!(scratch.path("REPO.buri").is_file());
}

/// A build file `gen` can't write is an error, not a run that said nothing.
#[test]
fn gen_says_when_it_cannot_write_a_build_file() {
    let scratch = Scratch::repo("command-line-gen-readonly");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    visibility: [\"//...\"]\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write("lib/a/extra.buri", "export fn two(): Int {\n    2\n}\n");
    let build = scratch.path("lib/a/BUILD.buri");
    let read_only = restrict(&build, 0o444);
    let run = scratch.run(&["gen", "//lib/a"]);
    drop(read_only);
    run.exits(2).says("cannot write ").says("BUILD.buri");
    assert!(!scratch.read("lib/a/BUILD.buri").contains("extra.buri"));
}

/// Every remembered answer of `gen --check` under `scratch`, as (path, text).
fn gen_records(scratch: &Scratch) -> Vec<(std::path::PathBuf, String)> {
    let mut found = Vec::new();
    for dir in std::fs::read_dir(scratch.path(".buri/cache"))
        .unwrap()
        .flatten()
    {
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            if let Ok(text) = std::fs::read_to_string(entry.path()) {
                if text.starts_with("buri-gen-answer-1\n") {
                    found.push((entry.path(), text));
                }
            }
        }
    }
    found
}

/// An answer `gen --check` remembered that no longer reads as one is asked
/// again: from a release that wrote it differently, or about a package or a
/// kind of rule that has since gone.
#[test]
fn a_damaged_remembered_gen_answer_is_asked_again() {
    let scratch = Scratch::copy_of(
        "command-line-gen-records",
        &tests_dir().join("repositories/cli/gen_check_remembers/repo"),
    );
    scratch.run(&["gen", "--check"]).ok();
    let with_generators: Vec<_> = gen_records(&scratch)
        .into_iter()
        .filter(|(_, text)| text.lines().nth(2).is_some_and(|n| n != "0"))
        .collect();
    assert!(
        !with_generators.is_empty(),
        "no remembered answer names a generator"
    );

    let damage = |edit: &dyn Fn(&str) -> String| {
        for (path, text) in gen_records(&scratch) {
            std::fs::write(path, edit(&text)).unwrap();
        }
        scratch.run(&["gen", "--check"]).ok();
    };
    // A package that is gone.
    let vanished = |text: &str| {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        if lines.get(2).is_some_and(|n| n != "0") {
            if let Some(line) = lines.get_mut(3) {
                *line = format!(
                    "gone/package{}",
                    line.find('\t').map_or("", |at| &line[at..])
                );
            }
        }
        lines.join("\n") + "\n"
    };
    damage(&vanished);
    // A kind of rule that is gone.
    let unkinded = |text: &str| {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        if lines.get(2).is_some_and(|n| n != "0") {
            if let Some(line) = lines.get_mut(3) {
                let mut fields: Vec<&str> = line.split('\t').collect();
                fields[1] = "gone-kind";
                *line = fields.join("\t");
            }
        }
        lines.join("\n") + "\n"
    };
    damage(&unkinded);
    // A format this release doesn't read.
    damage(&|text| text.replacen("buri-gen-answer-1", "buri-gen-answer-0", 1));
}

const RUNS: &str = r#"A program a page runs, and what it prints.

```buri run
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    io.println(ctx, "a latte").mapErr(fn(e) => "no")
}
```

```stdout
a latte
```
"#;

/// An example whose program fails when run is reported with how it ended.
#[test]
fn a_documented_program_that_fails_says_how_it_exited() {
    let scratch = Scratch::repo("command-line-doc-exits");
    scratch.write(
        "page.md",
        "Out of milk.\n\n```buri run\nfrom \"native\" import { NativeHost };\n\nexport fn main(_host: NativeHost): Result<(), Str> {\n    .Err(\"out of milk\")\n}\n```\n\n```stdout\nnothing\n```\n",
    );
    scratch
        .run(&["docs", "test", "page.md"])
        .exits(1)
        .says("this example does not run")
        .says("the example exited 1");
}

/// A `fail` block whose code checks cleanly is compiled too, so a rule only
/// compiling enforces is the one it claims.
#[test]
fn a_documented_failure_found_only_by_compiling_is_the_one_claimed() {
    let scratch = Scratch::repo("command-line-doc-compiled-failure");
    scratch.write(
        "page.md",
        "Money that wraps cents, not a number.\n\n```buri fail code=derive-operator-not-numeric\nfrom \"native\" import { NativeHost };\n\nderive Add for Cents;\nstruct Cents {\n    value: Int,\n}\n\nderive Add for Money;\nstruct Money {\n    cents: Cents,\n}\n\nexport fn main(_host: NativeHost): Result<(), Str> {\n    let _ = Money { cents: Cents { value: 1 } } + Money { cents: Cents { value: 2 } };\n    .Ok(())\n}\n```\n",
    );
    scratch.run(&["docs", "test", "page.md"]).ok();
}

/// A temporary directory that can't be made is why an example didn't run.
#[test]
fn a_documented_program_needs_a_temporary_directory() {
    let scratch = Scratch::repo("command-line-doc-tmpdir");
    scratch.write("page.md", RUNS);
    scratch.run(&["docs", "test", "page.md"]).ok();
    scratch
        .run_with_env(
            &["docs", "test", "page.md"],
            &[("TMPDIR", "/dev/null/nowhere")],
        )
        .exits(1)
        .says("this example does not run")
        .says("cannot create /dev/null/nowhere/");
}

/// A JavaScript runtime that isn't there is why an example didn't run.
#[test]
fn a_documented_program_needs_a_javascript_runtime() {
    let scratch = Scratch::repo("command-line-doc-runtime");
    scratch.write("page.md", RUNS);
    let missing = scratch.path("no-such-runtime").display().to_string();
    scratch
        .run_with_env(&["docs", "test", "page.md"], &[("BURI_JS", &missing)])
        .exits(1)
        .says("this example does not run")
        .says(&format!("cannot run {missing}: "));
}
