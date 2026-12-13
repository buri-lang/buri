# `other` row

The goal is 1M `other` lines per CPU second on every bench. `other` is the BURI_PROFILE `other` row plus the `run` row's own CPU. The full gap table is in ~/.buri-perf/other-2026-12-12-late.md. The local part guards used to split `other` are in ~/.buri-perf/other-parts-2026-12-12.diff, and phase 2's finer guards (`l:*`, `t:*`, `d:*`, `j:*`, `f:*`) are in ~/.buri-perf/other-parts-2026-12-13.diff. They are for measuring only and must not land. While parts are applied, the bench's `other` column is wrong, so read the BURI_PROFILE rows directly.

## Landed

- `unlisted()` maps each rule's files to the rules that list them (`RulePaths`), so each read path is hashed once. Guard: `profile::a_suites_read_is_looked_up_once` (`read paths looked up`).
- `encode_reads` and `reads_hold` take digests from the run's read memo (`recorded_digests`). Guard: `profile::a_test_run_digests_a_recorded_read_once` (`recorded reads digested`).
- `worked_out_from` is memoized per rule in `generators::Store`. Any recorded outcome empties the memo. Guard: `profile::a_test_run_walks_a_generating_rule_once` (`generated code's files walked`).
- `Cache::put` tags an entry with its length only, and `put_checked` (objects) adds the hash (§6.215). Guard: `profile::a_test_run_hashes_only_its_objects_into_their_cache_tags` (`cache entries hashed`).

## Remaining gaps, by CPU saved

Instructions on the private test build (P, 400k lines) and the monorepo build (M, 426k lines), measured at 6295434f0 with parts applied.

- **Cache store**: P 2.2G for 1846 stores, M 1.1G for 1124. It's the kernel floor: about 0.9M instructions per entry on APFS (create 500k, tag 126k, close 50k, write 180k per 50 KB). Packing entries is ruled out: the linker reads objects in place, and the sweep works per entry.
- **Restyle** in `load`: M 4.4G. Off limits.
- **Lint finish**: P 1.4G, M 1.2G. Census is 0.3G and `Text::of` 0.26–0.5G. Each rule costs 4–90M. Neither repeats work: one census per package and one `Text` per module. The cost is per expression and per identifier.
- **`t:answer`** (`generators::read_answer`): P 456M for 18.6 MB of answers, which is 24 instructions a byte. It's probably string unescaping plus one `String` per anchor's `file`. A line-level profile would settle it.
- **`d:program text`** (`read_as`, `Content::Program`): P 436M, 13 MB keyed. This is a second lex of every test source before the load lexes it again. Fixes are sharing the lex with the parse, which holds tokens in memory, or a cheaper comment stripper, which reuses less on whitespace edits. Both are trade-offs.
- **`finish_output` residual**: M 957M, split as `finish_native` 289M, `objects_named` 190M, `compile_analyzed` 166M, `link_cached` 147M and the rest under 100M. `objects_named`'s share is lowering and unit keys, which are off limits.
- **Other parts**: P read source 467M, submit group 412M, drive 367M, unlisted 296M, graph errors 292M, test key 282M, open 221M and job batch 211M. None was split further.

## Edit build (monorepo, one line in `pkg/p050/m3.buri`)

The edit build costs 37.1B against 45.4B cold, and a no-op build costs 2.1B. 48 of 50 programs depend on p050, and every one is checked, monomorphized and emitted again:

- **Native**: 1 object recompiles and 28 of 30 links come from the cache. Middle and lowering run anyway, 16,568 of 17,021 bodies, because unit keys need lowered code.
- **JavaScript**: all 18 programs are re-emitted whole, with byte-identical output. That's 13B of emit and 4B of restyle.
- **Lint**: 133 dependent targets run again, because a lint key covers the whole closure.

An early cutoff, a key taken after monomorphize, would skip most of this. It adds hashing to every cold build, so it's a trade-off for the user to decide.
