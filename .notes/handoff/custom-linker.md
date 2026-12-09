# custom-linker handoff (2026-12-09, phase 3)

Design and figures: `design/CUSTOM_LINKER.md`, "Prototype results" through "The default". `buri` now writes macOS arm64
dev builds itself. Any `BURI_LINKER` value (`lld`, `cc`, `system`, `mold`) links with a linker instead. Surgical is
removed.

- Code: `cli/src/build/direct.rs` (runtime walk, host writer, the mapped output file), `splice.rs` (segments, fixups,
  symbols, signature, fall-back reason), `image.rs` (dead strip from `main`, layout, relocation),
  `crates/hash/src/build/sha256.rs`. Tests: `cli/tests/native/direct.rs`.
- On `full` against lld: link 2.6 to 3.0 k cycles a line against 11.6 to 13.6 k, build CPU 0.6 s lower, footprint
  10 to 15 MB lower, `p4` 0.5% smaller, first launch level.
- Tests that count a linker's own work set `BURI_LINKER=lld` (`harness::A_LINKER` in the build suite).
- Known gaps:
  - A constant past 8 MB falls back to lld, and lld's link of it crashes too: stencil's Mach-O page addend wraps at
    24 bits (`ARM64_RELOC_ADDEND`). Fixing it removes the only fall-back
    `a_program_written_some_other_way_says_why_under_verbose` can trigger, so that test needs a new trigger then.
  - No unwind tables in the runtime part.
  - The test host is still linked by lld once per toolchain.
- Next: Linux (ELF), the same design: walk `libburi_rt.a` from the program's undefined symbols, write a static PIE
  with `R_*_RELATIVE` entries for `rcrt1.o`, no signature. Measure in the `buri-goals` VM.
- Goals and instruction rows are Linux callgrind, so nothing on macOS moves them. The link-cost guard is the
  "pages hashed for signatures" count.
