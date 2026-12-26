# Standalone Lean 4 formalisations and regression vectors

This directory holds:

* `Buri/Verify/Cert.lean` — the standalone Lean 4 formalisation of
  `crates/verify`'s linear-arithmetic proof certificate checker, along with
  `CertVectors.lean` and `vectors/cert.txt`.
* `vectors/exhaustiveness.txt` — 907 exhaustiveness regression vectors replayed
  against the compiler by `cli/tests/vectors/lean.rs`.
* `findings/` — historical language and checker findings discovered during
  formalisation, referenced by the reject test suite.

The hand-written Lean models of exhaustiveness and core type checking that
previously lived under `formal/Buri/{Patterns,Core,Syntax,Dynamics,Util}/`
have been retired and replaced by Hax-extracted Rust kernels in
`crates/kernel/` with first-principles Lean 4 proofs in
`crates/kernel/proofs/lean/`.

## Running it

```sh
nix develop                       # provides cargo, bun, and Lean
cd formal
lake build                        # must succeed
lake env lean Audit.lean          # must print no `sorryAx`
grep -rn 'sorry\|admit' Buri/     # must find nothing outside doc comments

cd ../cli && cargo test --test vectors lean::
```

Lean comes from the flake's `packages.lean`, which CI's `lean` job uses as well.
`formal/` stays dependency-free (core Lean only).
