# `other` on plain builds, after phase 2 (2026-12-16)

This work covers the "other" compile row of cold `buri build //...` runs. Test builds are covered in `other-test-build.md`. Phase 1's full breakdown is in ~/.buri-perf/other-build-1-2026-12-16.md.

To measure, use the scripts in /Volumes/buri-build/scratch/ob2:

- `mkvar.sh <variant>` builds release+LLVM from the worktree into `ob2/<variant>`.
- `measure.sh <variant> <tag> mono|priv` runs one cold profiled build.
- `pair.sh <tag> <n> <a> <b>` alternates two variants on both workspaces.
- To check the outputs, run `diff -rq run-<w>-base/.buri/out run-<w>-<v>/.buri/out | grep -v tools`. It should print nothing.

## Landed

- Phase 1: a shared check reads each module's import lines once. The monorepo's other row fell 5.5%. Guard: `profile::a_shared_check_reads_each_import_line_once`.
- Phase 2: the other row fell about 4% on the monorepo (6,896 M to 6,620 M) and about 3% on the private build (5,877 M to 5,671 M), measured in one session. Outputs are byte-identical.
  - The escape loop walks a function's locals again only once a round has redrawn that function. Guard: `profile::the_escape_loop_walks_only_what_a_round_redrew`.
  - The first relayed restyle keeps its drawings as they are, instead of renumbering them. `absorb` fell from 79 M to 17.5 M. Guard: `shared_check::the_first_restyle_keeps_its_graph_as_drawn`.
  - A shared program works out its unkeyed reads once for all its outputs (`Share::reads`). Guard: `profile::a_shared_program_looks_its_reads_up_once_for_all_outputs`.
  - `first_reaching` walks each body once and keeps a reverse call index. Guard: `profile::a_cross_build_walks_each_body_once_for_its_missing_call`, which runs on macOS only.

## What is left (monorepo / private, M instructions)

- `Shared::restyle` (about 2,125 / about 490). On the monorepo, 12 of its 50 runs draw a graph.
  - The first run that draws costs 849 M. It draws 14,894 parts fresh: graph0 301, the escape rounds 208, and the extractor walks 290. Walks cost about 130k instructions per declaration.
  - Each later run costs about 125 M. That splits into the rounds (about 50, mostly `Reach::grow`'s index), graph0 (14), the walks (20), `fill` (12), `read_by_node` (6) and the rest of `Flow::of` (7).
  - Ideas not tried yet:
    - Share folds between the checking walk and the rewriting walk.
    - Read-by-reachability only on demand.
    - Delta redraws.
- Cache stores (757 / 1,540) are blocked, because cache packing was declined.
- Generators (310 / 884). Tool builds take 122 / 309 and answers 91 / 334.
- Lint `one_target` (549 / 541). This is mostly real rule work plus `Text::of`'s lex.
- Freeing programs (407 / 157). Only cheaper freeing is allowed; skipping the free was declined.
- `record_clean_share` (307 / 184) includes a cache store.

## A finding on the check row

In Relayed and Afresh shared builds, the shared check's own style extraction looks unused, except for its diagnostics. Every built share uses `share.restyled`, which is set in actions.rs near line 508. Skipping that extraction may save a large part of the check row. It needs a way to keep its diagnostics, and it has not been measured.
