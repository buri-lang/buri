# custom-linker handoff (2026-12-09)

Design and figures: `design/CUSTOM_LINKER.md`, "Prototype results". Two prototypes landed behind switches, both dev
and macOS arm64 only: surgical (`BURI_SURGICAL_LINK=1`) and direct-write (`BURI_DIRECT_LINK=1`, which wins when both
are set). Resident lld stays the default.

- Code: `cli/src/build/surgical.rs` (splice, fixups, symbols, signature, shared fallback), `direct.rs` (runtime walk,
  host writer, then surgical's splice), `image.rs`, `test_host.rs`. The runtime looks for `__BURI_CONST,__buri_sites` and `__BURI_DATA,__bss` too. Tests: `cli/tests/native/surgical.rs` and
  `direct.rs`. Set either switch on the native suite to link every program the harness builds that way.
- Direct gets lld's disk, fixups and first launch at surgical's link cost: 3.26 k cycles a line on `full`, against
  surgical's 3.09 k and lld's 10.0 k. The 2.0 k bar is still missed.
- Next for link time: `image::lay_out` is 39% and SHA-256 of program pages 30%. Ideas: hash pages while writing them,
  and make `lay_out`'s relocation a flat loop. The runtime part is about 15%; the walked runtime could be cached per
  toolchain, as surgical caches its host.
- Known gaps: string table without suffix merging (programs 3% larger than lld's), no unwind tables, and `lay_out`
  reach falls back above about 8 MB of constants.
- `buri test` doesn't move with either linker, since running tests is nearly all its CPU.
- Switch-on failures that only count lld's work are listed in the design section; don't "fix" them by skipping.
