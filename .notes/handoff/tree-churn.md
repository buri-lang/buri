# Tree churn in dev codegen: handoff

Nothing landed but this note. No idea measured as a 1% win in simple code, and the private copy, the main target, gains
least from each.

Measured on origin/main a4f47d6b6, release, `BURI_THREADS=1`, cold `buri build //...`, best of 3. Codegen counts
monomorphize, middle, emit and link, with link's child instructions.

| Bench | Lines | Monomorphize | Middle | Emit | Link | Codegen per line | Peak RSS |
| --- | --- | --- | --- | --- | --- | --- | --- |
| full | 262,352 | 3.28B | 8.78B | 8.80B | 7.77B | 109.1k | 535–549 MB |
| monorepo | 425,819 | 3.05B | 8.89B | 18.39B | 13.36B | 102.6k | 690–733 MB |
| private copy | 400,100 | 2.34B | 14.12B | 14.89B | 14.25B | 114.0k | 702–756 MB |

## Where allocation goes

- Full makes 42.7M allocations: 9.7M in monomorphize, 16.3M in middle and 13.4M in emit.
- The size-class allocator is cheap in instructions. Under `--features alloc-counter`, which uses the system
  allocator, full takes 41.6B instead of 29.0B.
- In samples, free is about 6% of codegen time, alloc 4%, memmove 5.6% and clone 2%. Instructions show far less.
- Dropping the program in `finish_native` costs 293M on full and 110M on the private copy. It counts as "other", not
  codegen.
- Vec growth in `FnLower::push` and `rc::scan_func` is under 0.5% of samples on the private copy.

A per-program arena would save mostly free and drop glue. That's about 250M on full (under 1%), for a rewrite of every
tree type. Monomorphize already substitutes while it copies (`Monomorphizer::rewrite`).

## Pass costs

| Pass | full | private copy |
| --- | --- | --- |
| `inline` | 2.04B | 1.16B |
| `derives` | 0.63B | 0.22B |
| `keys::functions` | 0.88B | 0.52B |
| `vacate` | | 0.45B |
| `rc` answers | 0.21B | 1.34B |
| `rc` plan | 0.69B | 3.01B |
| `lower::run_with` | 2.12B | 5.07B |

On the private copy, the cost of `rc` and `lower` is spread across the scan, with no hot spot. `BodyIndex::go` is the
top item at 15% of `scan_func`.

## Held back

- Fusing `inline`'s `Own::of` re-walk into `fold_expr`'s walk. `Own::of` costs 58 instructions a node. It re-walks
  6.8M nodes on full and 3.9M on the private copy, so the fusion saves about 1% and 0.4%. Callee order doesn't
  matter after `Graph::of`, so a checkpoint per node, rolled back and re-walked only where a fold rewrites, would do.
- A per-body memo for `Monomorphizer::sub`. `substitute` is 11.5% of monomorphize's own time, so the memo saves at most
  about 0.7% on full and less on the private copy.
- The two together come to about 1.5% on full and under 1% on the private copy.
