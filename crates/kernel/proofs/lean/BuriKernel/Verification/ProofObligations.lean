import BuriKernel.Verification.ExhaustivenessSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# Proof Obligations for `buri-kernel`

`BuriKernel.lean` (generated on demand by Hax) imports this module, so
`lake build BuriKernel` type-checks every specification and proof below
against the freshly extracted Rust definitions in `BuriKernel.Extraction`.

- `BuriKernel.Verification.ExhaustivenessSpec`: first-principles semantics of
  pattern pools, pattern matching, matrices, and faithful type models.
- `BuriKernel.Verification.ExhaustivenessProofs`: soundness proofs directly on
  the Hax-extracted Rust functions (`plainly_covered_finite`,
  `specialize_matrix`, `default_matrix`, `expand_top_disjuncts`, `is_useful`,
  and `is_exhaustive`).
-/
