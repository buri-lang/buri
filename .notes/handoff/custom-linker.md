# custom-linker handoff (2026-12-09)

Design and figures: `design/CUSTOM_LINKER.md`, "Prototype results". The surgical prototype landed behind
`BURI_SURGICAL_LINK=1` (dev, macOS arm64). Resident lld stays the default.

- Code: `cli/src/build/surgical.rs` (splice, fixups, symbols, signature), `image.rs` (`Area::Sites` puts
  `__buri_sites` last in the const area), `test_host.rs` (the app host, never probed). The runtime looks for
  `__BURI_CONST,__buri_sites` and `__BURI_DATA,__bss` too. Tests: `cli/tests/native/surgical.rs`; set the switch on
  the native suite to splice every program the harness links.
- Misses: link 3.27 k cycles a line on `full` (bar 2.0 k), new disk blocks +5.6% over lld, first launch of a new
  program 235 ms against lld's 123 ms. Met: RSS, logical size, kernel-dev rows, output, codesign, reproducibility.
- Cheap next steps for link time: SHA-256 is about a third and already at hardware speed, so cut what it hashes (only
  new pages are hashed now); then `lay_out`'s relocation closures, the fixup sort, and the write.
- Disk and launch both come from carrying the whole runtime. Options: reuse the host's `__LINKEDIT` blocks rather than
  rewrite 1.4 MB a program, or direct-write (plan item 3) with a stripped runtime. The user decides whether to go on.
- Switch-on failures that only count lld's work are listed in the design section; don't "fix" them by skipping.
