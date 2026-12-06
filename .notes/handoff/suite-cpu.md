# Suite CPU: handoff

```sh
BURI_PRIORITY=1 /tmp/buri-heavy.sh --pool cargo nextest run --workspace ...
```

`--pool` runs the command in a warm build tree under `~/.buri-agent/targets/<n>/tree`, synced from the caller's checkout. A kernel lock gives each tree to one build at a time. The usage and design notes sit in the header of `~/.buri-agent/buri-pool.sh`. Briefs should tell agents to pass `--pool` for every cargo build, clippy and test. `buri-land.sh` doesn't use it, because another agent owns that script. Master copies of `buri-pool.sh` and `buri-heavy.sh` live in `~/.buri-agent/`. The pre-pool backup is `~/.buri-agent/backups/buri-heavy.sh.pre-pool-20261206`.

Install a script with `cp` to a temp file and then `mv`. Never `cp` over `/tmp/buri-*.sh`: a running bash reads its script as it goes.

Measured on 2026-12-06 (CPU-s = user + sys):

- Test build, cold tree: 400–560. Same source, warm tree: ~1. After a `cli/build.rs` or runtime change: ~355, the worst case, because it rebuilds `buri` and every test crate.
- `float_parity::the_runtimes_own_unit_tests_pass`: 23.5 → 1.6 s wall on a warm run. The binary is kept in `kept-builds`, keyed by rustc version, flags and the runtime sources.
- Docs: each id's markdown is fetched once per run through `sweep::once_per_run`. `no_page_shows_a_hidden_line` takes 0.02 s; `dense_keeps_every_example_verbatim` takes 2.3 s.
- The allocator tests compile only in the runtime's binaries. The `buri` bin has `test = false`. The audit estimated ~8–12 CPU-s for these; they weren't measured separately.
- Full suite, warm pool tree, no scratch kept: 731 CPU-s, 227 s wall. All 3948 tests passed. syspolicyd, XProtect and mds used 62 CPU-s during the run, counting all processes.

What's left:

- Fewer new executables. In steady state, almost all are `buri build` outputs in per-test scratch repos: `.buri/cache/*` and `.buri/out/*` are distinct files. Reusing them would change product behaviour, through a shared cache or hardlinked outputs, or would need an in-process loader. Each of these is a user call, so this phase didn't try them.
- `coverage_agrees` plain mode wasn't shared. Memcheck runs it under valgrind, and its flags and env differ from `debug_suite`'s run. Sharing it would change what Memcheck checks, which is a user call.
- Pool trees keep `target/tmp`. If disk runs low, delete `~/.buri-agent/targets/<n>/tree/target/tmp` for idle trees.
