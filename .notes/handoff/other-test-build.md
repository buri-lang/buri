# `other` on the private test build

Phase 1 (fd5aaa96d) read file types off the repository listing. Phase 2 cut lint work. The breakdown is in ~/.buri-perf/other-test-build-2026-12-13.md, and phase 2's figures are in ~/.buri-perf/other-test-build-2-2026-12-14.md. Phase 4 memoized `check_tests_assert`; its profile and figures are in ~/.buri-perf/other-test-build-4-2026-12-14.md. Phase 5 sped up `program_text`; figures in ~/.buri-perf/other-test-build-5-2026-12-14.md. Phase 6 fused lint's typed walks; figures in ~/.buri-perf/other-test-build-6-2026-12-14.md. Phase 7 left generator answers' anchors unread; profile and figures in ~/.buri-perf/other-test-build-7-2026-12-14.md. Phase 8 looked a generator's files up once; probe and figures in ~/.buri-perf/other-test-build-8-2026-12-14.md. Phase 9 cut lint and anchor work; probe and figures in ~/.buri-perf/other-test-build-9-2026-12-14.md. Phase 10 walked the repository once and chose the linker once; probe and figures in ~/.buri-perf/other-test-build-10-2026-12-14.md, notes in its commit message.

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

## Landed in phase 6

- One walk of each body feeds the census and the unused-variable, unused-context, context-bound, discarded-result, hand-rolled-discard and deep-nesting rules; each rule sorts its own list, so findings and order are unchanged. Those walks: 368 M to 185 M. Guard: `profile::lint_walks_each_body_once_for_every_rule` (the work label is now `nodes lint walks in bodies`).
- The census skips types a body already mentioned through a 1,024-entry direct-mapped table (mentions ~80 M to 37 M).
- `Text::of`'s identifier map is an open-addressing table over source spellings (`Spellings`): text loop 308 M to 288 M. Unit test `spellings_keep_each_name_apart`.
- `other` on the private test build -2.2%; cold lint of the private copy -4.5%.

## Landed in phase 7

- A profile of the whole row found generator answers (450 M, anchors 359 M) bigger than any lint rule, so it went first. Anchors written in the tools' compact form are kept as text and read on the first `GeneratedModule::anchors()` call (the editor's); other spellings are read eagerly as before. Guard: `generator_answers::a_build_leaves_an_answer_s_anchors_unread` (count `anchors read`).
- `json::quote_or_escape` finds a string's end eight bytes at a time.
- `other` -3.1% (medians 7,723 to 7,482 M). Lint output identical on the private copy and all 715 repository cases.

## Landed in phase 8

- `unlisted` looked each generating rule's files up in the read-path map once per suite (76.8k lookups, ~280 M). `RulePaths` now remembers each rule's answer by its file list and looks again only at files whose hash matches a path read since: 785 lookups. Rules are deduped once per call. Guard: `profile::a_test_run_looks_a_generating_rule_s_files_up_once` (count `generated reads looked up`). E2E: `profile::an_edit_to_a_generator_s_library_runs_the_suites_over_its_code_again`.
- `other` -3.1% (medians 7,505 to 7,271 M). Test results and lint output identical on the private copy.

## Landed in phase 9

- `todo-comment` searches only comment spans. Guard: `profile::todo_comment_searches_only_the_comments` (count `comment bytes searched for markers`).
- A package directory lint walks is kept on the round's `Listing` (`walked`), so graph errors and lint walk it once (48 walks to 24). Guard: `profile::a_build_that_lints_walks_a_package_directory_once`.
- `oversized-function` reads `tables_of` only for a body over the limit. Guard: `profile::oversized_function_reads_tables_only_for_a_long_body` (count `nodes read for tables`).
- `plain_anchors` matches fixed-width pieces and reuses `json::quote_or_escape`: 149 M to 65 M over 172,670 anchors. No work count drops; covered by the generator unit tests.
- `other` -2.9% (medians 7,332 to 7,122 M). Test results and lint output identical on the private copy.

## Landed in phase 10

- The workspace finds its packages in the lint records' `Listing` (`Workspace::load_listed`, `session::open_graph_listed`); a warm `Sources` opens from the listing its graph key walked. `collect_packages` is gone. Guard: `profile::a_run_that_lints_walks_the_repository_once` (count `repository directories listed`). E2E: `rare_paths::packages_are_found_through_links_and_unlistable_directories`.
- `actions::Linkers` asks `link::select` once a run per target, not once a suite (73.5 M). Guard: `profile::a_test_run_selects_its_linker_once` (count `linkers selected for keys`).
- `graph_key` hashes the build files' text the session loaded. Guard: `profile::a_test_run_reads_no_build_file_again_to_key_its_graph` (count `files read for keys`).
- `other` -2.5% (medians 7,111 to 6,930 M). Test results and lint output identical on the private copy.

## Left, by CPU saved

- **Phase 10 probe** (M): `ask_kept` start 77 and read 55; `check_json` prepare 29, run 50, put 32 (prepare runs before the cache lookup); `exchanged` request 71 (clones the fields every round), `read_answer` 147, `cache_put` 90; `lh:objects_named` 122 (object cache writes, blocked on packing); `gen:checks_start` residue 64. `buri lint` still walks twice (the `Sources` in `open_or_exit` is dropped before `Store::open`); the per-directory `is_root` stat is ~11 M a walk.


- **Phase 9 probe** (M, other-only): `verdict_keys` 922, lint finish 896 (census walk 203, `Text::of` 276 of which idents loop 98, warning comments 64 and shapes 51 before this phase), `prepare_for` 1,212 (`build_tools` 498, `checks_start` 232, answers 466: `read_answer` 194 before this phase, `run_artifact` 137, `cache_put` 89, `ex:request` 62), `open` 200, `store_open` 126, `plan` 198, `graph_errors` ~70, lint `flush` 65.

- **`put_checked`** (~2,070 M): file create 1,142, write 469, xattr tag 261, FxHash tag 200 (~0.6 instructions a byte). Almost all of it is the cache-file write that packing would remove, so it stays blocked on the user.
- **Verdict keys**: source reads ~400 M over 1,630 files (kernel cost), `program_text` 301 M, goldens 132 M read plus 130 M hash over 323 files read once each. Nothing repeats.
- **Phases in `test`'s pass** (phase 8 probe, M): lint after the build 814, generators' `prepare_for` 631, `graph_errors` 211, `open` 160, `plans` 117.
- **`tools::program_key`**: 147 calls, but only ~25 M is avoidable (record hits and base keys); the rest is compiling 5 tools.

- **Census node** (~132 M inside the fused walk): mostly `reach`/`builds` on misses and the `Con` bitset work. The bare walk is ~74 M of the fused 185 M.
- **Other lint rules** on the private copy: `unused_declarations` ~48 M, `tests_assert` ~42 M, `dead_code` ~39 M, `Text::of`'s other checks (~288 M with the lex).
- **Remaining typed walks**: `check_ctx_rebindings` through `check_test_titles` still walk on their own; folding them into `Walk::node` is the same pattern as phase 6.
- **Test keys**: `program_text` is ~148 M of emission over a ~192 M lex. Sharing the lex with the parse is a trade-off awaiting the user.
- **Repeated repo walks**: `collect_packages` plus the sources listing cost about 0.02 s together. Taking packages from the listing changes edge cases (a dangling or non-file `BUILD.buri`), and `Workspace::load` runs before `Sources` exists. Not done.
