## What it does

```
buri verify //...
```

Runs Buri's static verifier over every target in scope, checking all `requires`, `ensures`, struct `invariant`, and `recurses`/`terminates` clauses with its in-tree proof-producing solver and certificate checker.

Functions with no contracts, no calls to `requires`-constrained functions, and no invariant-carrying structs are skipped in O(1), keeping verification linear in the verified code.

`buri build --release` runs the same verification pass as a hard gate before code generation and uses the checked certificates to elide proven `at()` bounds checks, safe integer division checks, and proven overflow checks.

## What it reads

Every library, binary, and test source declared by the selected targets (and their transitive dependencies).

## Exit status

- `0` — every contract and invariant verified cleanly
- `1` — one or more type errors or unproved contract obligations
