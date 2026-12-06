# CI cache

Landed:

- PR #387, `8b9ab43c4`: the runtime archives move into main's cache. The `cache` job in ci.yml re-saves what a land PR's jobs uploaded, because main pushes skip every job and PR caches are private to their PR.
- PR #390, `c1568deb4`: sccache joins the same cache (`.github/actions/build-cache`), keyed `buri-build-<os>-<arch>-<sha>`. `caches.yml` reruns CI, Memcheck and Races on main when `Cargo.lock`, the toolchain, `flake.lock` or the Lean files change, so rust-cache, Lean and proto caches refresh. PRs never save (`a_pull_request_saves_no_cache` in `cli/tests/ci.rs`).

Runner-minutes, land PRs:

| PR | CI | Memcheck | Races |
| --- | --- | --- | --- |
| 385, before | 206.6 | 124.3 | 17.7 |
| 387, cold archives | 238.7 | 92.8 | 16.6 |
| 390, cold sccache | 234.7 | 99.2 | 19.5 |
| 392, warm, red | 211.9 | 96.4 | 16.8 |

- Memcheck saves 25–31 runner-min a landing from the runtime archives.
- CI shows no saving yet. PR 392 touched `crates/docs`, which nearly every crate depends on, so sccache hit 4–5 of 26 Rust compiles. sccache only pays off on landings that leave `stdlib`, `docs` and `diagnostics` alone. Restoring the 2.5 GB x64 cache costs ~20 s a job.
- PR 392 failed on its own test changes (`own_scheduler`, `recovery`, `split_packages`), so its CI figure undercounts.

Cache: 11.16 GB total. `buri-build-*` is 4.6 GB (x64 2.5, arm64 1.5, macOS 0.6) and shrinks to the used entries at the next save. Leftover `buildscript-*` and `coverage-buildscript-*` caches (~1.9 GB) are obsolete; deleting them was denied to the agent, so they wait for the user or LRU eviction.

Next:

- Measure CI on a green landing that doesn't touch `stdlib`, `docs` or `diagnostics`. If sccache still doesn't save more than its restore time, drop it from the build cache.
- Clippy makes 0 sccache requests but restores the whole cache. It still needs the runtime archives (`cli/build.rs` runs), so splitting the two paths is the fix, if worth ~20 s.
