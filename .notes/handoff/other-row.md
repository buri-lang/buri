# `other` row

The goal is 1M `other` lines per CPU second on every bench. `other` is the BURI_PROFILE `other` row plus the `run` row's own CPU. The full gap table is in ~/.buri-perf/other-2026-12-12-late.md. The local part guards used to split `other` are in ~/.buri-perf/other-parts-2026-12-12.diff. They are measuring-only and must not land.

## Landed

- `unlisted()` maps each rule's files to the rules that list them (`RulePaths`), so each read path is hashed once. Guard: `profile::a_suites_read_is_looked_up_once` (`read paths looked up`).
- `encode_reads` and `reads_hold` take digests from the run's read memo (`recorded_digests`). Guard: `profile::a_test_run_digests_a_recorded_read_once` (`recorded reads digested`).
- `worked_out_from` is memoized per rule in `generators::Store`. Any recorded outcome empties the memo. Guard: `profile::a_test_run_walks_a_generating_rule_once` (`generated code's files walked`).

## Remaining gaps, by CPU saved

Measured on the private test build, after the fixes.

1. Cache store (`Cache::store`, from `objects_named`, `emit_into` and `link_test_binary`): about 2.2G instructions on the private test build, 1.2–1.7G on monorepo. Off limits for this phase (cache writes).
2. Restyle in `build.rs` `load`: 9.9G of 16.3G on the monorepo build. Off limits (restyle).
3. Lint finish (`one_target`, `check_hygiene` and the rules): 1.2–1.4G. The cost is spread across many rules, with no single hot spot.
4. Tool exchange: about 0.7G across 48 exchanges. It is spread across check_file, request writing, answer JSON parsing and a cache store.
5. Digests: about 0.5G. These are SHA-256 of sources for keys, already computed once per build with SHA instructions. `Content::Program` (`read_as`) is likely most of it. Not looked at.
6. drive, submit group, job front and batch, graph errors and open: each 0.2–0.55G. None has been looked at.
7. Read source: about 0.5G of open/read syscalls, which are needed.
