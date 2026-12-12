# core/map: one descent per change

Done on branch runtime-map:

- `alter`, `remove`, `pop`, `countBy` and `groupBy` walk the tree once and rebuild only the path. On a map nothing else holds they write in place.
  - `alter` goes through `alterNode`, which answers the new node and the size change.
  - `remove` is `pop` without the value. A miss on a shared map copies the path, as `OrderedMap.remove` already does.
  - `countBy` and `groupBy` call `upserted`.
- `map.pop(key)` answers `(Option<V>, Map<K, V>)`. `map.take` is gone.
- No `upsert` or `getOrInsert`: the 2026-12-11 research doesn't ask for them.
- `printDecls` in `core/buri/ast` groups its `derive`s with `get` and `insert` instead of `groupBy`. Through `groupBy`, its Int-keyed map's `upsertNode` instance carries a collision arm no declaration index can reach, and `insertNode` never sees a key twice, so stdlib MC/DC fell by 2 conditions in CI. The `get`-then-`insert` form is what `groupBy` ran before, and it's off any hot path.

Later phases:

- **Open-coded unique splice:** `insertAt`, `replaceAt`, `removeAt` and `exchangeAt` still call `cli/runtime/splice.rs`. Open-coding the unique path waits until field moves lands, since `splice.rs` and `crates/middle` are off limits until then.
- **JS map values:** JS map splices copy, so every value taken out of a map is shared and `groupBy` copies each group on every push. See the queue.
- **Pop then insert back:** this allocates a new `Entry` per round, because `pop` frees the old one. It's fine for the value, which isn't copied.
