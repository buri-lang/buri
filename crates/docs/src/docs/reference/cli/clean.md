## What it does

Removes `.buri/out`, the build cache (`.buri/cache`, or `cache_directory` from `REPO.buri`), `.buri/link/`, and the `out` symlink. Pass `--outputs` to remove only `.buri/out`.

`.buri/cache` also stores `buri lint` records ([`lint.md`](lint.md#what-a-second-run-costs)), so the next lint starts cold.

Once per day, a completed `buri build`, `test`, `lint`, or `gen` removes cache entries unused for four days. Report a bug if you ever need `buri clean` to fix a build, because cache keys hash every input.
