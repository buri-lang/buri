# custom-linker handoff (2026-12-09, phase 4)

Design and figures: `design/CUSTOM_LINKER.md`, "Prototype results" through "Linux". `buri` now writes macOS arm64 and
Linux (musl, aarch64 and x86_64) dev builds itself. Any `BURI_LINKER` value (`lld`, `cc`, `system`, `mold`) links
with a linker instead. Surgical is removed.

- Code: `cli/src/build/direct.rs` (runtime walk, host writer, the mapped output file), `splice.rs` (segments, fixups,
  symbols, signature, fall-back reason), `image.rs` (dead strip from `main`, layout, relocation),
  `crates/hash/src/build/sha256.rs`. Tests: `cli/tests/native/direct.rs`.
- On `full` against lld: link 2.6 to 3.0 k cycles a line against 11.6 to 13.6 k, build CPU 0.6 s lower, footprint
  10 to 15 MB lower, `p4` 0.5% smaller, first launch level.
- Tests that count a linker's own work set `BURI_LINKER=lld` (`harness::A_LINKER` in the build suite).
- The program's code sits at the end of the host's `__TEXT`, so crash reports and `sample` name its frames.
  `direct::link` lays out the runtime, then the program with the host's `__DATA` as a gap between its code and
  constants (`image::Gap`, `Laid::hole`), then moves `__DATA` up past the code and writes the host.
- Known gaps:
  - No unwind tables in the runtime part. Nothing visible misses them: `design/CUSTOM_LINKER.md`, "No unwind tables".
  - The test host is still linked by lld once per toolchain.
- Linux: `cli/src/build/direct_elf.rs`, the default for baked and cross musl. In a Lima VM on `full`: link 0.21 s
  against mold's 0.74 s, build CPU 0.6 s lower, RSS, programs and `.buri` all smaller.
- Linux left:
  - A gcc `cc` with no musl driver at all builds dev programs too: the hermetic refusal waits for a link a driver
    must run (`link::select` takes the profile). `BURI_TEST_FALL_BACK` (test-hooks) forces a written link to fall
    back.
  - A gcc `cc` with a musl driver on `PATH` is written with the baked musl. `BURI_MUSL=system`, `BURI_MUSL=off`
    (glibc) and an unbaked system musl still link with a linker; glibc's cost is in the design note.
  - x86_64 is checked by CI and the Mac's cross build only, not run locally.
  - In the VM's `nix develop .#coverage` shell, `build_driver::the_link_runs_through_the_c_driver_cc_names` fails:
    `cc` there is gcc with no musl `--target`. It passes in the default shell and on CI.
- Goals and instruction rows are Linux callgrind, so the Linux direct link's work is in them; macOS changes don't
  move them. The link-cost guard is the
  "pages hashed for signatures" count.
