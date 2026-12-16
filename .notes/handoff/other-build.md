# `other` on plain builds, after phase 1 (2026-12-16)

This work covers the "other" compile row of cold `buri build //...` runs. Test builds are covered in `other-test-build.md`. The full breakdown and figures are in ~/.buri-perf/other-build-1-2026-12-16.md. To measure, use the scripts in /Volumes/buri-build/scratch/ob1. `measure.sh` takes a variant built by `mkvar.sh`. `pair.sh` alternates a base build with a new one.

## Landed in phase 1

- A shared check reads each module's import lines once (`Imports::of`), and walks the prelude and the eager modules once (`Reached::library`). Before, every unit rescanned the items of each module it reached.
  - Reach on the monorepo fell from 513 M to 128 M.
  - The monorepo's other row fell 5.5%, from about 7,060 M to 6,675 M.
  - The private build's other row fell about 1%.
  - Guard: `profile::a_shared_check_reads_each_import_line_once`.

## What is left, largest first (monorepo / private, M instructions)

- Cache stores (757 / 1,540) are blocked, because cache packing was declined.
- `Shared::restyle` (2,353 / 492) is the largest unblocked item. Of its 50 runs, 15 draw a style graph.
  - The cost is spread out: `Flow::graph` takes about 30%, the extractor walk about 20%, and consteval, formatting and `Remembered::absorb` most of the rest.
  - There is no single hot spot, so this needs an algorithmic change.
- Generators (310 / 884). Tool builds take 122 / 309 and answers 91 / 334.
- Lint `one_target` (549 / 541). This is mostly real rule work plus `Text::of`'s lex.
- Freeing programs (407 / 157). Most of the time goes to `ExprKind` drop glue and the allocator's `give`. Only cheaper freeing is allowed; skipping the free was declined.
- `record_clean_share` (307 / 184) includes a cache store.
- Share reads (157 / 81). `share_reads` runs again for each output of a target, each time with a fresh `RulePaths`. A per-share memo would save up to the JS side.
- `cross_calls` (about 0 / 84). `backend::first_reaching` walks every body once per widening round. One walk with a reverse call index would do.
  - A guard needs a cross output whose runtime lacks `net`, which is macOS-only, so the test must be host-gated.
