# `other` on plain builds, after phase 3 (2026-12-16)

This work covers the "other" compile row of cold `buri build //...` runs. Test builds are covered in `other-test-build.md`. Phase 1's full breakdown is in ~/.buri-perf/other-build-1-2026-12-16.md.

To measure, use the scripts in /Volumes/buri-build/scratch/ob3:

- `mkvar.sh <variant>` builds release+LLVM from the worktree into `ob3/<variant>`. Point its `cd` at your worktree first.
- `measure.sh <variant> <tag> mono|priv` runs one cold profiled build.
- `pair.sh <tag> <n> <a> <b>` alternates two variants on both workspaces.
- To check the outputs, run `diff -rq run-<w>-base/.buri/out run-<w>-<v>/.buri/out | grep -v tools`. It should print nothing.
- `prb.diff` adds `profile::probe(name)`, which prints the instructions spent inside a named scope, and probes `Shared::restyle`'s parts. Apply it to a scratch build only.

## Landed

- Phase 1: a shared check reads each module's import lines once. The monorepo's other row fell 5.5%. Guard: `profile::a_shared_check_reads_each_import_line_once`.
- Phase 2: the other row fell about 4% on the monorepo (6,896 M to 6,620 M) and about 3% on the private build (5,877 M to 5,671 M). Guards are named in phase 2's commits.
- Phase 3 fixed a correctness bug and made no perf change. See the next section.

## Phase 3: skipping the shared check's style extraction is blocked

Skipping the extraction in Relayed and Afresh shared builds was measured with a probe build. Outputs stayed byte-identical.

| Workspace | Check row | Other row |
|---|---|---|
| Monorepo | 2,970 M to 1,972 M (−34%) | 6,618 M to 6,642 M (flat) |
| Private build | 2,646 M to 2,033 M (−23%) | 5,658 M to 5,661 M (flat) |

Three things still need the shared extraction:

- **Lint.** It reads the checked bodies. A build that lints (`check_during_build: true`) hands lint the shared analysis.
- **Library and lint shares.** They report and cache `share.reported`, which holds extraction's `style-not-static` and `alpha-out-of-range`.
- **The lint cache.** It records those diagnostics too.

Restyling each library only for its diagnostics would likely cost more than the skip saves. The skip becomes possible only if those diagnostics come from somewhere else, such as the per-program restyles, deduplicated by place.

While measuring this, phase 3 found a bug. Extraction rewrites a static style into its classes, and lint and the language server walked the rewritten bodies. So a local or a field read only inside such a style was reported `unused-variable` or `unused-field`. References, hover, highlights, definition, call hierarchy and document colours also missed it.

`styles::run` now keeps each declaration it rewrites as it was written. `Checked::*_as_written` hands those to lint and the language server. The e2e tests are `linting/a_read_inside_a_static_style_is_a_read` and `lsp/a_read_inside_a_static_style_is_found`. `gen`'s `resolved_by_role` and coverage still read the rewritten bodies. No visible failure was found for either.

The fix costs nothing measurable. In one session, the monorepo's check row was 2,970.3 M with the fix and 2,970.1 M without it, and outputs were byte-identical.

## `Shared::restyle`, probed (monorepo, one cold build)

It made 50 restyles in total, 13 of which drew a graph. They cost 2,178 M:

- `Flow::of`: 1,446 M.
  - graph0: 451 M.
  - Escape rounds: 796 M. `Reach::grow` takes 421 M of this, and `Edges::reindex` takes 242 M of that over about 87 calls. Escaping takes 166 M and redraws 183 M.
  - `read_by_node`: 72 M.
  - The rest: 83 M.
- Extractor walks: checking 259 M, rewriting 255 M.
- `fill`: 150 M.
- Scan: 36 M.
- `absorb`: 20 M.

On the private build, restyle costs 469 M: graph0 181 M, rounds 68 M, walks 114 M, `fill` 23 M.

## What is left (monorepo / private, M instructions)

- `Shared::restyle` (about 2,180 / about 470).
  - `Edges::reindex` copies the whole `at` index each round. An overlay could save about 200 M on the monorepo: keep each demand's old places and skip GONE ones on lookup, append new places in a tail index, and consolidate once at the end. The order must stay "old places less the gone, then the new ones". Guard it with `Work::StyleReadsSorted`.
  - Other ideas: share folds between the checking walk and the rewriting walk, read by reachability only on demand, and delta redraws.
- The check row's extraction skip, which is blocked as described above.
- Cache stores (757 / 1,540) are blocked, because cache packing was declined.
- Generators (310 / 884). Tool builds take 122 / 309 and answers 91 / 334.
- Lint `one_target` (549 / 541). This is mostly real rule work plus `Text::of`'s lex.
- Freeing programs (407 / 157). Only cheaper freeing is allowed; skipping the free was declined.
- `record_clean_share` (307 / 184) includes a cache store.
