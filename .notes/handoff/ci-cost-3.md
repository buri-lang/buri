# CI cost, phase 3

Landed in PR #394; main is at `349affb7b`.

- **The advisory `release` job is gone.** It ran the whole suite a second time with `backend-llvm`. `buri-llvm`'s 17 tests and the `backend-llvm` doctests moved to `llvm conformance (x86_64)`, where they take 2 s. The coverage shards already run the rest of the suite with `backend-llvm`.
- **Races runs inside memcheck.yml** as the `races` job, on the x86_64 `build` artifact, and `races.yml` is gone. The test counts are unchanged: 23, 115 and 59. These now read only CI and Memcheck: `caches.yml`, the nightly's gate, ci.yml's `cache` job, and `/tmp/buri-land.sh` with its master copy `~/.buri-agent/buri-land.sh`. The land script still waits for Races on a tree that has `races.yml`. The old script is backed up at `~/.buri-agent/backups/buri-land.sh.pre-ci-cost-3`.
- **proto, tree-sitter and minimal run in `test (x86_64)`.** `proto::the_conformance_runner_passes` now runs for real inside the suite, through `CONFORMANCE_TEST_RUNNER`. The no-default-features build is the leg's first step, before any apt install.
- **apt installs from the image's lists** through `.github/actions/apt-install`, which runs `apt-get update` only when the install fails. It has not had to so far.

Runner-minutes, #393 against #394:

| Change | Saved per landing |
| --- | --- |
| `release` job | 14.0 |
| Races builds | 11.3 (17.5 → 6.2) |
| proto job | 2.6 (170 s job, 13 s of steps added) |
| tree-sitter job | 1.2 (232 s job, 162 s step) |
| minimal job | 1.0 (158 s job, 98 s step; 148 sccache misses that main's cache now holds) |
| apt | none measurable: 6–31 s a step either way, mostly cold disk reads of the lists and the dpkg database |

Totals: CI 216.1 → 174.3, and Memcheck plus Races 118.4 → 101.5. That is 334.5 → 275.8 in all. About 20 minutes of the drop is sccache, not these changes.

**sccache stays.** #394 changed no crate, and every compiling job hit on all its cacheable workspace crates: 311 hits and 154 misses. 148 of the misses were the new no-default-features build. Jobs this phase didn't touch fell by about 20 runner-minutes against #393, which changed `crates/docs`. For example, the coverage builds went from 28.5 to 20.0 min, and the validation gates from 5.4 to 3.1. The restore costs 16–41 s a job. Clippy makes 73 requests, none of them cacheable.

Left from the report's CI list:

- **Nix closure cache (task 3), not done.** A coverage shard spends about 10 s fetching the nixpkgs source and about 20 s building the rust-overlay toolchains. The closure is 2.9 GB, and the 10 GB cache already holds 11 GB. The option is a selective cache of the nixpkgs source and the built toolchain paths, saved by caches.yml. nextest is already pinned (`the_flake_downloads_the_test_runner_at_an_accepted_version`).
- **Clippy restores the whole build cache** but gets no sccache hits. It needs only the runtime archives, so splitting the cache paths would save about 20 s on each clippy job.
- **The apt action could be reverted** for simplicity, since it saves nothing measurable.
- **Obsolete `buildscript-*` caches** (about 1.9 GB) wait for the user to delete them.
