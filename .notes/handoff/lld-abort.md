# lld-abort handoff (2026-12-08)

`buri build //...` on a large private workspace had about 10 links per run fail with `clang: error: unable to execute
command: Abort trap: 6`. It wasn't a race.

- Every failure was a linux-x86_64 cross link, and the failures also happen with `BURI_THREADS=1`.
- On the plain shell PATH, `rustc` is rustup's `stable` toolchain, which lacks the `llvm-tools` component. Its `rust-lld`
  loads `libLLVM.dylib` from the directory only that component fills, so dyld aborts it. The cross link drove rustc's
  `gcc-ld/ld.lld` shim without checking that it starts. `nix develop` and `RUSTUP_TOOLCHAIN=1.99.0` (which has
  llvm-tools) hide it.
- Fix (`cli/src/build/link.rs`): `starts(linker)` asks `--version` once per process and records a yes under
  `~/.buri/linker-starts/`. A shim that doesn't start gives way to the `ld.lld` on PATH, passed by its directory as
  `-B`. On the host path, a broken `ld64.lld` or `mold` gives way to the next choice. `version_of` is memoized per
  process, so `starts` and the identity probe share one spawn.
- Linker-choice code touched, all in `cli/src/build/link.rs`:
  - `select_cross`: `lld_dir` is `runtime_cross::rust_lld_dir()` filtered by `starts(dir/ld.lld)`, otherwise the
    parent directory of `ld.lld` from PATH when that one starts, otherwise `None`.
  - `choose`: in the probing loop, a candidate (mold, `ld.lld` or `ld64.lld`) must pass `starts`. A forced
    `BURI_LINKER` isn't checked.
  - New `starts(linker)`: the record under `~/.buri/linker-starts/` (via `record_for`), otherwise `version_of`.
  - `version_of`: memoized per process in `ASKED` (a per-path `OnceLock`), shared with the identity `probe`.
  - `resident::link`, `run_linker` and `CDriver::link` are unchanged. A resident linker is still looked for only
    beside the chosen `linker`.
- Tests: `build_driver::a_linker_that_does_not_start_is_passed_over` and
  `cross_runtime::a_cross_link_whose_rust_lld_does_not_start_uses_the_lld_on_path`. Both failed with the abort before
  the fix.

Open, not fixed here: threaded dev builds of that workspace write different macOS programs from run to run. Two
`BURI_THREADS=1` builds match. In one program a stencil-compiled lambda gets an extra `glue$release` call in some runs,
so the ownership decision for a unit depends on thread timing. The suspect is the lower-once memo (0f878e4fb,
7db832c9f, d86475ba6). Details and evidence are outside git, in `~/.buri-perf/nondeterminism-2026-12-08.md`.
