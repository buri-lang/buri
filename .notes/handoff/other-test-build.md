# `other` on the private test build

Phase 1 (fd5aaa96d) read file types off the repository listing. Phase 2 cut lint work, described in design/PERFORMANCE.md §6.222. The breakdown is in ~/.buri-perf/other-test-build-2026-12-13.md, and phase 2's figures are in ~/.buri-perf/other-test-build-2-2026-12-14.md. Phase 4 memoized `check_tests_assert` (§6.236); its profile and figures are in ~/.buri-perf/other-test-build-4-2026-12-14.md. Phase 5 sped up `program_text` (§6.237); figures in ~/.buri-perf/other-test-build-5-2026-12-14.md.

## Landed in phase 2

- `no-comments` findings are made only where `REPO.buri` runs the rule. Guard: `profile::a_lint_makes_no_finding_for_a_rule_turned_off`.
- The census asks `index.derived` instead of copying it per target, and `Census::read_whole` is gone: intrinsic calls never appear in a checked body. Covered by the existing derive cases.
- `Text::used` holds only imported names. Guard: `profile::a_lint_keeps_only_imported_names_for_unused_imports`.
- `dead-code` resolves only imports into its own package (`Workspace::package_of_path`). Guard: `profile::dead_code_resolves_only_imports_into_its_own_package`.
- `unused-variable` takes one walk. Guard: `profile::unused_variables_walk_each_body_once`.

## Landed in phase 4

- `check_tests_assert` keeps per function whether it reaches an assertion, across tests: 27.6k bodies walked fell to 11.9k, `other` -1.6%. Guard: `profile::lint_walks_a_helper_the_tests_share_once`. E2E: `linting/tests_sharing_helpers`.

## Landed in phase 5

- `program_text` writes runs of plain tokens through a stack buffer, short spellings as a 16-byte window: 476 M to 340 M over 1,371 files, byte-identical, `other` -1.6%. No work count drops; unit test `program_text_spells_what_one_token_at_a_time_spells`.
- The census's `read` and `variants` sets are hash sets (-12 M).

## Left, by CPU saved

- **`Text::of`** (~284 M a lint of the private copy; identifier loop 117 M): an open-addressing table keyed by an 8-byte prefix took 60 instructions an identifier against 119 in a bench (~44 M, ~0.5%), about 40 lines. Not done.
- **Lint census** (~155 M; bodies loop 152 M, 915k mentions, 29% miss `mentioned`): skipping a type equal to the last one saved only 0.9 M, not landed. Needs a cheaper miss path.
- **Typed walks**: about ten `typed::walk`s a body, ~40 instructions a node each, ~260 M together from `check_ctx_rebindings` through `check_test_titles`. Fusing them is a big refactor.
- **Test keys**: `program_text` is now ~148 M of emission over a ~192 M lex. Streaming into SHA-256 was slower (phase 4). Sharing the lex with the parse is a trade-off awaiting the user.
- **Repeated repo walks**: `collect_packages` plus the sources listing cost about 0.02 s together. Taking packages from the listing changes edge cases (a dangling or non-file `BUILD.buri`), and `Workspace::load` runs before `Sources` exists. Not done.
