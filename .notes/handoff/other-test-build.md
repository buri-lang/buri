# `other` on the private test build

Phase 1 (fd5aaa96d) read file types off the repository listing. Phase 2 cut lint work, described in design/PERFORMANCE.md §6.222. The breakdown is in ~/.buri-perf/other-test-build-2026-12-13.md, and phase 2's figures are in ~/.buri-perf/other-test-build-2-2026-12-14.md.

## Landed in phase 2

- `no-comments` findings are made only where `REPO.buri` runs the rule. Guard: `profile::a_lint_makes_no_finding_for_a_rule_turned_off`.
- The census asks `index.derived` instead of copying it per target, and `Census::read_whole` is gone: intrinsic calls never appear in a checked body. Covered by the existing derive cases.
- `Text::used` holds only imported names. Guard: `profile::a_lint_keeps_only_imported_names_for_unused_imports`.
- `dead-code` resolves only imports into its own package (`Workspace::package_of_path`). Guard: `profile::dead_code_resolves_only_imports_into_its_own_package`.
- `unused-variable` takes one walk. Guard: `profile::unused_variables_walk_each_body_once`.

## Left, by CPU saved

- **Lint census** (~263 M): `Census::mention` per expression. One walk already. It would need a cheaper type mention, not fewer walks.
- **`Text::of` identifiers** (~164 M): one hash lookup per identifier plus `Owned::declares`.
- **`check_tests_assert`** (~88 M, 27.6k bodies walked): each test re-walks shared helpers. A per-target memo of functions that reach no assertion would cut it, with identical findings.
- **Typed walks**: lint still runs about ten separate `typed::walk`s per body. Fusing them is a big refactor.
- **Test keys** (1.10 B): the full lex in `program_text` is what the token-stream key is made of. Identical invalidation needs it. Sharing the lex with the parse holds tokens in memory, and a whitespace stripper reuses less. Both are trade-offs, not done. Streaming program text into SHA-256 instead of building a `Vec` is a small pure win left.
- **Repeated repo walks**: `collect_packages` plus the sources listing cost about 0.02 s together. Taking packages from the listing changes edge cases (a dangling or non-file `BUILD.buri`), and `Workspace::load` runs before `Sources` exists. Not done.
