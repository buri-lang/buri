## What it does

```
buri verify //...
buri verify --json //...
```

Runs Buri's static verifier over all selected targets, checking `requires`, `ensures`, struct `invariant`, and `decreases` clauses.

Functions without contracts, constrained calls, or invariant-carrying structs skip verification in `O(1)`.

`buri build --release` runs this same verification pass before code generation and uses checked certificates to elide proven `at()` bounds, safe division, and overflow checks.

## What it reads

Reads every library, binary, and test source declared by the selected targets and their transitive dependencies.

## Exit status

Exits `0` when every contract and invariant verifies cleanly, and `1` on any type error or unproved obligation.
