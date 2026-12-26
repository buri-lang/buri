import BuriKernel.Extraction
import BuriKernel.Verification.CertSpec

/-!
# First-Principles Specification for Buri's Constant Integer Evaluation Kernel

This file states the exact mathematical range and semantic specifications for
`buri_kernel::consteval`, which is called directly by
`crates/semantics/src/compiler/semantics/consteval.rs`:

1. `IntFitsI128Spec`: a mathematical integer fits in both the target `IntKind`
   range (`IntKindRange`) and the `i128` backing store of `consteval::Value::Int`.
2. `IntCmpSpec`: exact mathematical comparison semantics over `Int`.

Variable names are kept descriptive so readers unfamiliar with Lean can follow
every definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.cert buri_kernel.consteval
open BuriKernel.Verification.Cert

namespace BuriKernel.Verification.Consteval

/-- Whether `mathValue` lies within both the exact mathematical range of
    `intKind` and the signed 128-bit range `[-2^127, 2^127 - 1]`. -/
def IntFitsI128Spec (intKind : IntKind) (mathValue : Int) : Prop :=
  IntKindRange intKind mathValue ∧
  -(2 ^ 127 : Int) ≤ mathValue ∧
  mathValue ≤ (2 ^ 127 : Int) - 1

/-- Exact mathematical comparison semantics over `Int`. -/
def IntCmpSpec (cmpOp : IntCmpOp) (leftMath rightMath : Int) : Prop :=
  match cmpOp with
  | .Eq => leftMath = rightMath
  | .Ne => leftMath ≠ rightMath
  | .Lt => leftMath < rightMath
  | .Le => leftMath ≤ rightMath
  | .Gt => leftMath > rightMath
  | .Ge => leftMath ≥ rightMath

end BuriKernel.Verification.Consteval
