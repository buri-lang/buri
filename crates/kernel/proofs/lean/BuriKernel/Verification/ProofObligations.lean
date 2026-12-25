import BuriKernel.Verification.ExhaustivenessSpec
import BuriKernel.Verification.ExhaustivenessProofs
import BuriKernel.Verification.CertSpec
import BuriKernel.Verification.CertProofs

/-!
# Proof Obligations for `buri-kernel`

`BuriKernel.lean` (generated on demand by Hax) imports this module, so
`lake build BuriKernel` type-checks every specification and proof below
against the freshly extracted Rust definitions in `BuriKernel.Extraction`.

- `BuriKernel.Verification.ExhaustivenessSpec` & `ExhaustivenessProofs`:
  soundness proofs directly on the Hax-extracted Rust exhaustiveness kernel.
- `BuriKernel.Verification.CertSpec` & `CertProofs`:
  soundness proofs directly on the Hax-extracted Rust type-certificate,
  integer-range, primitive-op, concreteness, purity/effect-isolation, and
  loop-continue checkers, plus first-principles core progress & preservation.
-/
