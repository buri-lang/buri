# `other` on the private test build, after phase 8 (2026-12-16)

Phase 1 (fd5aaa96d) read file types off the repository listing. Phase 2 cut lint work. The breakdown is in ~/.buri-perf/other-test-build-2026-12-13.md, and phase 2's figures are in ~/.buri-perf/other-test-build-2-2026-12-14.md. Phase 4 memoized `check_tests_assert`; its profile and figures are in ~/.buri-perf/other-test-build-4-2026-12-14.md. Phase 5 sped up `program_text`; figures in ~/.buri-perf/other-test-build-5-2026-12-14.md. Phase 6 fused lint's typed walks; figures in ~/.buri-perf/other-test-build-6-2026-12-14.md. Phase 7 left generator answers' anchors unread; profile and figures in ~/.buri-perf/other-test-build-7-2026-12-14.md. Phase 8 looked a generator's files up once; probe and figures in ~/.buri-perf/other-test-build-8-2026-12-14.md. Phase 9 cut lint and anchor work; probe and figures in ~/.buri-perf/other-test-build-9-2026-12-14.md. Phase 10 walked the repository once and chose the linker once; probe and figures in ~/.buri-perf/other-test-build-10-2026-12-14.md, notes in its commit message. Phase 11 cut the generator exchange's copies, tool starts and `buri lint`'s second walk; probe and figures in ~/.buri-perf/other-test-build-11-2026-12-14.md.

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

## Landed in phase 11

- A tool process starts through `posix_spawn`, not a fork of the whole `buri` process (116.6 M over 7 starts). `start_alone` marks descriptors close-on-exec in the parent under the `FORKS` write lock and puts them back after the start. Unit test `a_tool_process_holds_its_three_streams_and_nothing_else` now also checks that the inherited descriptor comes back as it was. No work count drops.
- `tools::request` writes a request's JSON straight from the ask, without building a `Value`. `json_str_into` finds the next byte to escape eight bytes at a time (`first_escaped`). The request writes cost 62 M on the probe, mostly that byte-at-a-time scan; the split after the change was not probed. `ask_kept` trims the answer in place instead of copying it. Unit tests `a_request_is_the_object_of_its_fields` and `first_escaped_finds_what_a_byte_at_a_time_scan_finds`.
- `buri lint` and `buri generate` open the session from the listing they walked (`open_and_resolve_listed`), so lint walks the repository once and prepares generators once. Guard: `profile::a_run_that_lints_walks_the_repository_once` now covers `lint` (old: 8 listings, now 4). Cold lint on the private copy: `other` 3,634 to 3,018 M.
- The repository walk asks the disk whether a directory is a root only when its listing names a `REPO.buri`. Guard: `profile::the_repository_walk_asks_only_a_directory_listing_a_repo_buri_for_a_root` (count `directories asked for roots`, old 4, now 1). E2E: `rare_paths::a_nested_repository_is_a_repo_buri_file_even_through_a_link`.
- `check_json` prepare stays before the cache lookup: every lookup missed on a cold run (30 of 30), and the key depends on what prepare reads.
- `other` -2.2% (medians of 4 pairs, 6,998 to 6,843 M). Test results and lint output identical on the private copy.

## Landed in phase 7 (2026-12-16)

- The profile's count of lines of code reads each file once, counting newlines since the last token, instead of binary-searching every token; the repeat check hashes with FxHasher. `profile::lexed` 804 M to ~240 M. It runs only under `BURI_PROFILE`, so this is profiler work that sat in `other`, not build CPU. Guard: `profile::the_line_count_reads_a_file_once` (count `bytes searched for line ends`). Unit test `code_lines_counts_each_line_a_token_touches_once`.
- `other` on the private test build: 6,806 to 6,307 M (-7.3%, 17.0k to 15.8k a line). Monorepo build -7.4%, test -11.8%. Figures in ~/.buri-perf/other-test-build-7-2026-12-16.md.

## Landed in phase 8 (2026-12-16)

- A build or test without `--watch` keeps the bytes a key or a hash reads (`SourceMap::with_bytes`), from `remember_reads` on, and the next key or hash reads them from memory. A parse (`SourceMap::read`) takes them out instead of copying them; a copy for the parse raised the goals' `ci parse cost` 1.4% (callgrind charges the copy but not the kernel's). `--check-reproducible` keeps nothing, as its two builds must each read the tree afresh. Guard: `profile::a_test_run_reads_each_source_off_the_disk_once` (count `source files read`). E2E: `check_reproducible::a_target_edited_between_rounds_is_reported`. Lint's second `BUILD.buri` read and `encode_reads`' re-reads are gone.
- Private test build, no probes, 2 runs each (M): `other` 6,358 to 6,257 (-1.6%), `lex+parse` 984 to 781, all phases 36,515 to 36,240. Keeping a copy for the parse too gave `other` ~6,176, since lint hashes some parsed sources after the parse; it's the variant the goals gate refused. Test results identical. Figures in ~/.buri-perf/other-test-build-8-2026-12-16.md.

## Left, by CPU saved

Phase 8 (2026-12-16) probe, M, beyond phase 7's list below:

- **Goldens** 259 over 82.5 MB: hardware SHA-256 at ~1.5 instructions a byte, and chunked reads measured no faster than one buffer. Little left.
- **`read_answer`** 146: texts with escapes fall back to `Parser::string`; unescaping in place might save 30-40.
- **Lint hashing parsed sources** ~80: the files a parse took are opened again by lint's closure hash. Hashing from the `SourceFile` text, or hashing before the parse, would save it.
- **Repeat opens left** ~10-15: ~69 `.buri`, 39 proto and ~30 `schema.json` files still opened twice, through readers that don't use `SourceMap::read`.
- **`build_tools`' link** 266 may be mostly attribution of the linker child's wait; not split out.

Phase 7 (2026-12-16) probe of `other`, ~6.85 B before its change (M):

- **Blocked, cache stores** ~1,900: create 1,098, write 519, xattr 258. Kernel cost on this Mac (a create is ~550k instructions, an open ~150k).
- **Generators' `prepare_for`** 993: `build_tools` 418 (tool compile 115, link 266), `run_rule` 585 (exchange 399: `read_answer` JSON 146 at ~7.8 instructions a byte over 18.6 MB, put 91, `run_artifact` 69, request 37).
- **`verdict_keys`** 946: `prepare_test_keys` 367, `test_key` 578 (`suite_key` ~316, goldens 257 over 82.5 MB of PNGs); source digests 726 including `program_text` 302.
- **Lint `finish`** 732: `one_target` 588 (`Text::of` 182, census walk 175, `unused_declarations` 49, `tests_assert` 46, `dead_code` 41, `unused_imports` 38, `function_shapes` 38, `remember` 32).
- **The profile's own line count** 240 left. Charging it to no phase would take it out of `other` entirely; not done.
- **Smaller:** `Lexical::of` 75, `note_reads` 107, `put_roots` 90–154, `queue_batch` 88, test workers (`run_member` 191, `batch_job` 200, `start_js` 111). `encode_reads` re-reads 195 sources as bytes; lint's graph key reads each `BUILD.buri` a second time (~25 M).

Earlier lists:

Every lever below that isn't blocked is under 1% of `other` (~68 M).

- **Blocked:** `tk:link` 222 M (object cache writes), `cache_put` 85 M (cache-file writes; needs packing).
- **Phase 11 probe** (M): `rm:anchors` 75 and `rm:text` 65 over 52 generated modules (`plain_anchors` and `Parser::string`'s unescape); `gen:build_tools` 61; `cs:inputs` 58 over 24 rules (`Checks::start` clones each input's text into its ask); `ra:read` 57 (the answer's kernel read; a bigger buffer saves little); `cj:run` 50 (could reuse prepare's parse, ~parse cost); `ex:needs` 28 (file reads); `tk:base_key` 20; `tk:kept_get` 19. The cost of a `posix_spawn` start was not measured separately.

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
