# Work queue

Unblocked work, best first. Standing order still holds: red CI, bugs, Valgrind, coverage, performance.

## In flight
- `runtime-gap`
- `other-row`
- `restyle-2`
- `cache-cleanup`
- the codegen cache-key bug

## Next
1. **Private test build dev codegen, at 89% of goal.** About 463 same-name units hold group-dependent code, roughly 12% of codegen. Blocked until the codegen cache-key bug fix lands.
2. **Parse standard library modules once per process.** `monorepo-ci` lexes 4.5 MB, of which only 3.0 MB is distinct. Helps test builds. See `~/.buri-perf/parse-gaps-2026-12-12.md`.
3. **Make `buri format` and its corpus test agree on JSON.** The command formats only JSON listed in a rule's inputs, but the corpus test checks every JSON file, so its advice doesn't fix what it reports.
4. **Retry the profile line-count patch** (`~/.buri-perf/other-profile-line-count-2026-12-12.diff`). It was blocked by a +1.3% arm64 parse count from code layout.
5. **Shrink the bundled lld.**
