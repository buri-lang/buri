import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's JS-FFI Crossing Rules Kernel

This file states the declarative crossing specification for
`buri_kernel::crossing`, which is called directly by
`crates/semantics/src/compiler/semantics/crossing.rs`.

Variable names are descriptive so readers unfamiliar with Lean can follow every
predicate directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.cert buri_kernel.crossing

namespace BuriKernel.Verification.Crossing

/-- Declarative JS-FFI crossing rule for every Buri primitive type. -/
def PrimCrossingSpec (primType : PrimType) : Option PrimCrossing :=
  match primType with
  | .Boolean | .Str | .F32 | .F64
  | .Int .I64 | .Int .U64 | .Int .I128 | .Int .U128 => some .Same
  | .Int .I8 | .Int .I16 | .Int .I32
  | .Int .U8 | .Int .U16 | .Int .U32 => some .Widened
  | .Char | .Template => none

end BuriKernel.Verification.Crossing
