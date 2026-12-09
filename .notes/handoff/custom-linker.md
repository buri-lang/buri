# custom-linker handoff (2026-12-09, phase 2)

Design and figures: `design/CUSTOM_LINKER.md`, "Prototype results", then "Faster and smaller, still opt-in". Both
linkers are still behind switches, dev and macOS arm64 only: surgical (`BURI_SURGICAL_LINK=1`) and direct-write
(`BURI_DIRECT_LINK=1`, which wins when both are set). Resident lld stays the default.

- Code: `cli/src/build/surgical.rs` (splice, symbols, signature, `add_names`, `hash_pages`), `direct.rs` (runtime
  walk and host writer), `image.rs` (layout, relocation, cutting replaced weak atoms), `crates/hash/src/build/sha256.rs`
  (`pages`, four lanes). Tests: `cli/tests/native/direct.rs` and `surgical.rs`. Set either switch on the native suite
  to link every program the harness builds that way.
- Direct now links `full` at 2.2 to 2.5 k cycles a line (lld: 10 to 13 k) and cuts whole-build CPU by about 0.6 s on
  `full` and 1.5 s on `monorepo`. The 2.0 k bar is still missed. SHA-256 runs at the hardware's rate, so what's left is
  `lay_out`, the fixup sort in `Link::write` and the file write.
- Not the default yet, because it isn't a pure win: `full`'s peak footprint is 3% over lld's (`monorepo` is level), and
  `p4` is 0.9% larger.
- Next, macOS:
  - Dead-strip program atoms from `main`, as lld's `-dead_strip` does. `image::Hole` already cuts atoms out, so
    reachability only has to choose which. This closes the size gap and shrinks the image.
  - Stream `__BURI_TEXT` to the file instead of holding the whole image in memory. That closes the footprint gap.
  - Then switch the default. Rewrite the tests that only count lld's own work so each states its behaviour under the
    linker actually used: fake linkers, archive staging, libSystem symbol counts, driver probes, "no new executable"
    counts, the app-host extra link. Keep `BURI_LINKER=lld` as the escape hatch, with an e2e test.
- Next after that: Linux (ELF), the same design.
- Goals and instruction rows are Linux callgrind, so nothing on macOS moves them. The link-cost guard is the
  "pages hashed for signatures" count.
- Known gaps: no unwind tables, and `lay_out` reach falls back above about 8 MB of constants.
- Don't "fix" the switch-on failures that only count lld's work by skipping them.
