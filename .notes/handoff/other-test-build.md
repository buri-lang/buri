# `other` on the private test build

Phase 1 (fd5aaa96d) read file types off the repository listing. Phase 2 cut lint work, described in design/PERFORMANCE.md §6.222. The breakdown is in ~/.buri-perf/other-test-build-2026-12-13.md, and phase 2's figures are in ~/.buri-perf/other-test-build-2-2026-12-14.md. Phase 4 memoized `check_tests_assert` (§6.236); its profile and figures are in ~/.buri-perf/other-test-build-4-2026-12-14.md.

## Landed in phase 2

- `no-comments` findings are made only where `REPO.buri` runs the rule. Guard: `profile::a_lint_makes_no_finding_for_a_rule_turned_off`.
- The census asks `index.derived` instead of copying it per target, and `Census::read_whole` is gone: intrinsic calls never appear in a checked body. Covered by the existing derive cases.
- `Text::used` holds only imported names. Guard: `profile::a_lint_keeps_only_imported_names_for_unused_imports`.
- `dead-code` resolves only imports into its own package (`Workspace::package_of_path`). Guard: `profile::dead_code_resolves_only_imports_into_its_own_package`.
- `unused-variable` takes one walk. Guard: `profile::unused_variables_walk_each_body_once`.

## Landed in phase 4

- `check_tests_assert` keeps per function whether it reaches an assertion, across tests: 27.6k bodies walked fell to 11.9k, `other` -1.6%. Guard: `profile::lint_walks_a_helper_the_tests_share_once`. E2E: `linting/tests_sharing_helpers`.

## Left, by CPU saved

- **Lint census** (~263 M): `Census::mention` per expression. One walk already. It would need a cheaper type mention, not fewer walks.
- **`Text::of` identifiers** (~164 M): one hash lookup per identifier plus `Owned::declares`.
- **Typed walks**: lint still runs about ten separate `typed::walk`s per body. Fusing them is a big refactor.
- **Test keys** (1.10 B): the full lex in `program_text` is what the token-stream key is made of. Identical invalidation needs it. Sharing the lex with the parse holds tokens in memory, and a whitespace stripper reuses less. Both are trade-offs, not done. Phase 4 tried streaming program text into SHA-256 through a buffered sink and a per-line newline cursor: byte-identical, but slower (487 M against 475 M over 1,371 files), so not landed. The emission itself costs ~270 M of the ~450 M; the lex ~175 M.
- **Repeated repo walks**: `collect_packages` plus the sources listing cost about 0.02 s together. Taking packages from the listing changes edge cases (a dangling or non-file `BUILD.buri`), and `Workspace::load` runs before `Sources` exists. Not done.
