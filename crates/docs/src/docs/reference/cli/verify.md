## What it does

```
buri verify //...
buri verify --json //...
buri verify --lean //...
```

Runs Buri's static verifier over all selected targets, checking `requires`, `ensures`, `onCrash`, struct `invariant` and `transition`, `refinement`, and `decreases` / `increases` clauses.

`buri build --release` runs this same verification pass before code generation without eliding runtime bounds, division, or overflow checks. External boundary guards stay enforced in release builds.

## Obligation outcomes (`--json`)

Every obligation ends in one of four statuses:

- `proved`: discharged by the built-in verifier (backed by `cert.rs` / `formal/Buri/Verify/Cert.lean`) or the Lean 4 kernel. Only `proved` satisfies a required obligation.
- `refuted`: a concrete counterexample or falsifying violation was found.
- `unknown`: the solver hit a budget/completeness limit or `lake` was unavailable for `--lean`.
- `unsupported`: the verifier encountered an unmodeled construct and failed closed.

Multiple branches for the same obligation aggregate into one top-level outcome (`refuted` > `unknown` > `unsupported` > `proved`) with distinct `#path:N` entries. Warm and cold `--json` runs replay identical obligations, spans, outcomes, and assumptions.

## Lean 4 auditing (`--lean`)

`buri verify --lean` exports the lowered Verification IR to `BuriModel.lean`, compiles every `BUILD.buri` `proofs { sources, guarantees }` block in an isolated per-package Lake workspace, and runs `Audit.lean` to verify that every exported theorem and declared guarantee is a genuine `theorem` using only Lean 4's standard axioms (`propext`, `Classical.choice`, `Quot.sound`). When `lake` is unavailable, `--lean` reports `lean_unavailable` and exits `1`.

## Trusted computing base & scope

- **Trusted components:** parser, typechecker, single fail-closed lowering pass (`crates/verify/src/lower.rs`), certificate checker (`crates/verify/src/cert.rs`, machine-checked sound in `formal/Buri/Verify/Cert.lean`), `lean_export.rs`, and the Lean 4 kernel.
- **Deductive vs. bounded checks:** `buri verify` and `buri verify --lean` prove properties for all inputs satisfying declared preconditions and invariants. Runtime tests and differential suites check execution correspondence over bounded/sampled domains and do not substitute for deductive proof.

## What it reads

Reads every library, binary, test, and `proofs.sources` file declared by the selected targets and their transitive dependencies.

## Exit status

Exits `0` when every expected obligation and declared guarantee ends in `proved`, and `1` on any type error, missing obligation, or `refuted` / `unknown` / `unsupported` outcome.
