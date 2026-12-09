# custom-linker handoff (2026-12-09)

Design: `design/CUSTOM_LINKER.md`. Next phase: prototype the surgical linker for dev builds on macOS arm64.

- Start from `cli/src/build/image.rs` (layout and the four relocation kinds) and `cli/src/build/test_host.rs` (a host
  linked once per toolchain from all of `libburi_rt.a`). The host needs `-headerpad` for the new load commands.
- New code: append `__BURI_*` segments before `__LINKEDIT`, add the app's absolute words to `LC_DYLD_CHAINED_FIXUPS`,
  merge symbols, content-hash `LC_UUID`, ad-hoc signer (4 KiB pages, `buri-hash`'s SHA-256; Go's
  `cmd/internal/codesign` is the reference). Fall back to lld with a `--verbose` reason on any refusal.
- TDD with e2e: a dev `buri build` program runs as the lld-linked one does (output, exit status, signal),
  `--check-reproducible` holds, `codesign -v` passes, `sample` names a Buri function.
- Baseline to beat, bench `full` at `bfca16dee`: lld children 6,063 M instructions over 12 links (23.1 k a line,
  9.1 k cycles a line), plus 377 M inside buri. Biggest link `p4`: 381 units, 949 M alone, 178 M of it `libSystem.tbd`.
- Relink harness: in `.buri/link/<key>/`, expand the manifest's keys to `.buri/cache/<2>/<rest>` and substitute them
  for the `objects` argument of `$BURI_HOME/link-replay/*` (fields NUL-separated; strip the `\x01` marker). Use Python
  or a response file. Bash's `${var/…}` on the 30 KB argument list costs 35 B instructions and swamps the count.
- Watch: the `:allocations` kernel rows. Force-loading the runtime could run an initializer that dead stripping dropped.
- In parallel, without overlapping: the lld patch that parses `libSystem.tbd` once in the resident before it forks.
