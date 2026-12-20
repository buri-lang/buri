//! **The build system**, driven as a user drives it.
//!
//! Every module here runs the real `buri` binary in a repository nobody else
//! can see — a scratch tree under `CARGO_TARGET_TMPDIR`, named with the process
//! id, built by `harness::Scratch`. Nothing writes inside a checked-in tree.
//!
//! | Module | Corpus | Question |
//! |---|---|---|
//! | [`init`] | scratch | That `buri init` writes a repository that builds and tests, and that a second run refuses. |
//! | [`repositories`] | `repositories/` | One repository per build-system rule, each with a manifest of what the CLI does in it and the output that produces. |
//! | [`diagnostics_paths`] | scratch | That the JSON an editor sends is read as written, a source too big to hold is refused, a long line of wide characters is cut between them, and a damaged build record is passed over. |
//! | [`codegen_sharing`] | scratch | That a codegen unit two programs compile alike, closures included, is compiled by the first and restored by the second, that an edit to one program's closure recompiles that unit alone, that closures written alike in different parents stay apart, and that programs built together report a shared unit alike. |
//! | [`command_line`] | scratch | What the command line says when it is asked badly: no command, a flag with a value it can't take, a misspelled command, a query that names nothing, a skill no longer shipped, a `.gitignore` to merge into, and a remembered `gen` answer that no longer reads. |
//! | [`coverage_runs`] | scratch | That a killed `buri test --coverage` takes its test runners with it, and that a run's report holds only its own counts, with another run beside it or one killed before it. |
//! | [`cross_runtime`] | scratch | That a build for another machine starts its runtime before loading a program, and only when an output its policy allows needs it, builds it once for every program that needs it, and reports alike whether the runtime was cached or built. |
//! | [`custom_platforms`] | `repositories/custom-platforms/` | That a repository platform's artifact answers when the host it was written for calls it, and that editing its `js` file rebuilds it. |
//! | [`build_command`] | scratch | What `buri build` itself answers: `--check-reproducible` with nowhere to write its rounds, beside a broken build file and on a library alone, and two pages in one run. |
//! | [`build_driver`] | scratch | What `buri build` does around the compiler: `--check-reproducible` on a native artifact, an output this machine can't build, an artifact path something else holds, a cache that rotted, the C driver and linker a link runs through, the debug information a Linux artifact leaves out, and the macOS program store. |
//! | [`cache_cleanup`] | scratch | That a build removes cache entries no build has used for days, at most once a day, and keeps what it or a build beside it uses. |
//! | [`build_rules`] | scratch | The build graph's rarer shapes — misplaced platform rules, imports that name no module, outputs that collide — and what `gen` leaves alone or keeps from an unsaved editor buffer. |
//! | [`closed_stdout`] | `example/` | That a reader leaving early, as `head -1` does, ends every command by `SIGPIPE`, quietly, and that a pipe left open prints what a file would. |
//! | [`edit_loop`] | scratch | What an edit that changes no behaviour costs the next build or test run: a doc comment re-runs no suite, a comment or trailing blanks lowers no body, and an output this host refused is not built again. |
//! | [`example`] | `example/` | The worked monorepo — the largest body of Buri here — builds, tests, lints and formats clean. |
//! | [`incrementality`] | scratch | What the cache may and may not do, read off the `--explain` transcript. |
//! | [`hermeticity`] | scratch | That a spawn is deterministic, that a perturbed environment changes neither bytes nor verdicts, and that concurrent builds leave the cache intact. |
//! | [`generator_answers`] | scratch | That a tool's answer reads alike however its JSON is spelled, says what is wrong with one that is not an answer in the words it always did, has its anchors read without a JSON value, and that a request carries an input with its escapes. |
//! | [`generator_failures`] | scratch | What a build says when a tool process answers nothing, dies, says too much or needs files outside the repository; tools built from each other; contracts and request types the loader refuses. |
//! | [`generators`] | scratch | That a generated module reaches the host's native backend and its linker, and that the generator the toolchain ships is compiled once per repository. |
//! | [`goals`] | scratch | That the compile goals' generated workspaces are the same every time and build lint-clean, that the monorepo's tests pass, and that their report names each goal phase with its rate and cache cost, against a baseline that only falls. |
//! | [`heap`] | scratch | That the heap check every suite here runs under is really on — in a `buri run` artifact and in the binary `buri test` spawns — and that a program which really leaks is really reported. |
//! | [`host_files`] | `repositories/custom-platforms/cloudflare_kv/` | That a platform's `js` file is read for its exports however it is written, cut off or malformed, and that the module built from it still answers. |
//! | [`json_patterns`] | scratch | What each regular expression a JSON schema's `pattern` holds matches, and why each refused one is refused. |
//! | [`json_schema_suite`] | `json-schema/` | That `buri lint` holds JSON files to the official JSON Schema 2020-12 test suite. |
//! | [`loading`] | scratch | That every import of a path is answered alike, however many modules write it, and that a workspace's bookkeeping stays within its bound a module. |
//! | [`many_findings`] | scratch | That a file with thousands of findings publishes each once, where it is, across edits, and that `lint --fix` over a thousand of them leaves the program printing what it printed. |
//! | [`monorepo`] | scratch | A large repository's shape, scaled down: what a warm run, a comment edit and a generator's input edit may not redo, and that a link does not start the C driver. |
//! | [`profile`] | scratch | That `BURI_PROFILE=1` reports each phase a run went through, that a run without it prints nothing extra, and that checking and emitting large shapes is linear in their size. |
//! | [`progress`] | scratch | What a terminal shows while `buri test` and `buri build` run — a row per build, link, generator and suite with its timer, the counts, and nothing left once the run ends — and the `still running` lines a pipe gets instead. |
//! | [`scheduling`] | scratch | That suites build and run side by side, report in suite order, and are reused across an edit that cannot change them. |
//! | [`stencil`] | `repositories/stencil/` | That programs reaching the debug backend's rarer paths build and do what the language says. |
//! | [`verbose`] | `repositories/testing/verbose/` | What `buri test --verbose`'s goldens blank out: the unit each time is spelled in, build times against the run, verdicts cached before there were times, and the list each pass of a watch loop prints. |
//! | [`test_runners`] | scratch | What `buri test` says when a native test process fails the heap check, never starts, dies after its last block, writes stray lines, or can't be run at all. |
//! | [`test_selection`] | scratch | Which tests of an edited suite run again: only those whose code the edit reaches, and every one that failed, under `--force`, or after a toolchain change. |
//! | [`watch`] | scratch | What `buri watch` declares as its input set, and what it re-runs when one of them moves. |
//! | [`serving`] | `repositories/serving/` | That `buri run` on a page builds the artifact and serves it — the shell for every route, the files beside it as themselves, and `--watch` rebuilding into the next request. |
//! | [`web_storage`] | `repositories/platform/storage_on_a_page/` | That a page's `Storage` reaches IndexedDB through `web`'s `main.mjs`, survives a reload, and turns a full quota or a refusal into an error. |
//! | [`work_counts`] | scratch | The work `buri test` does per scenario — suites built and reused, objects compiled, links, new executables, test processes, files written — pinned exactly on each backend. |
//!
//! ```text
//! cargo test -p buri --test build                          # all nine
//! BURI_BLESS=1 cargo test -p buri --test build repositories::  # record the goldens
//! BURI_KEEP=1  cargo test -p buri --test build             # keep the scratch trees
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "test code. The lint set in `Cargo.toml` pins a promise about the \
              toolchain — that no input panics it — and a harness that drives \
              the toolchain is not the toolchain. A test that unwraps fails on \
              the line that broke, which is what a test is for, and threading \
              `?` through an assertion buys nothing. `clippy.toml` exempts \
              `#[test]` functions already; this covers the helpers around them."
)]

#[path = "../harness/mod.rs"]
mod harness;

// The benchmark's generator, for `loading`'s bounds on each pinned shape.
#[path = "../../benches/generate.rs"]
#[allow(dead_code)]
mod generate;

// The compile goals' workspaces, for `goals`, which writes them but leaves
// the timing to the benchmark.
#[path = "../../benches/workspace.rs"]
#[allow(dead_code)]
mod workspace;

mod build_command;
mod build_corners;
mod build_driver;
mod build_files;
mod build_rules;
mod cache_cleanup;
mod check_reproducible;
mod checking;
mod closed_stdout;
mod codegen_sharing;
mod command_line;
mod coverage_runs;
mod cross_runtime;
mod custom_platforms;
mod diagnostics_paths;
mod edit_loop;
mod example;
mod executable_identity;
mod fix_refusals;
mod format_corners;
mod generator_answers;
mod generator_failures;
mod generators;
mod goals;
mod heap;
mod held;
mod hermeticity;
mod host_files;
mod incrementality;
mod init;
mod instances;
mod javascript;
mod javascript_reuse;
mod json_patterns;
mod json_schema_suite;
mod json_schemas;
mod json_syntax;
mod kernels;
mod kvstore;
mod loading;
mod many_findings;
mod memory_counts;
mod middle;
mod monorepo;
mod open_files;
mod profile;
mod programs_at_once;
mod progress;
mod rare_paths;
mod repositories;
mod reproducible_files;
mod runs_at_once;
mod runtime_bench;
mod scheduling;
mod serving;
mod shared_check;
mod shared_test_check;
mod stencil;
mod test_corners;
mod test_host;
mod test_runners;
mod test_selection;
mod verbose;
mod watch;
mod web_storage;
mod work_counts;
