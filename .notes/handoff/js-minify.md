# JS minify: cheaper dead-code pass

Landed: `reachable` (javascript.rs) resolves names to declaration positions first and walks only live declarations. Dead bodies are never read. Output is byte-identical on full, monorepo and the private workspace.

Guards:

- Unit tests `dead_code_elimination_*` in javascript.rs. `reads_no_dead_body` counts identifiers read; adding dead functions must not change it.
- Profile counter "javascript names read for dead code".
- e2e case `cli/tests/repositories/javascript/compared_types`.

Measured, emit instructions, best of 3, BURI_THREADS=1:

| Bench | Before | After |
| --- | --- | --- |
| full | 8963M | 8817M |
| monorepo | 18512M | 18187M |
| private ws | 14983M | 14879M |

Tried and held back:

- A cross-program memo of cleaned functions. Output stayed identical, but clone and hash overhead (~694M) beat the hits (~660M) on full.
- Clean once after merge, sharing the cleaned body between functions the merge's renames made identical. Saved 300M on full but cost 200M on monorepo, which had no such twins. Hashing renamed bodies is the overhead; it needs a cheap prefilter before it pays.

Where JS emission time goes on full (4 pages): generate 2.4G, clean_function 2.2G (first-round substitution 1.0G), print 263M, merge 270M + 194M. Ideas not tried: fewer String keys in `LocalFacts`, and not emitting `const a=b;` aliases in generate (31.7k of 201k lines in one page).
