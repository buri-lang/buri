import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's LLVM Loop-Bounds & Overflow Kernel

This file states the mathematical specifications for `buri_kernel::loop_bounds`,
called directly by `crates/llvm/src/compiler/backend/llvm/{deferred.rs, versioned.rs}`:

1. `I64Min`, `I64Max`, `InI64Range`: exact mathematical two's-complement range
   `[-2^63, 2^63 - 1]` for signed 64-bit integers.
2. `DeferredStartLimit`, `DeferredTermLimit`, `DeferredProductLimit`,
   `DeferredSumsLimit`, `VersionCountLimit`: exact mathematical constants
   governing deferred overflow checks and counted-loop versioning.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.loop_bounds

namespace BuriKernel.Verification.LoopBounds

/-- Exact minimum representable `i64` integer (`-2^63`). -/
def I64Min : Int := -(2 ^ 63)

/-- Exact maximum representable `i64` integer (`2^63 - 1`). -/
def I64Max : Int := (2 ^ 63) - 1

/-- Whether a mathematical integer lies within `[i64::MIN, i64::MAX]`. -/
def InI64Range (x : Int) : Prop :=
  I64Min ≤ x ∧ x ≤ I64Max

/-- Mathematical limit `2^62` for deferred running-sum initial values. -/
def DeferredStartLimit : Int := 2 ^ 62

/-- Mathematical limit `2^32` for deferred running-sum terms. -/
def DeferredTermLimit : Int := 2 ^ 32

/-- Mathematical limit `2^31` for deferred range-product operands. -/
def DeferredProductLimit : Int := 2 ^ 31

/-- Mathematical limit `2^30` for total deferred running-sum operations. -/
def DeferredSumsLimit : Int := 2 ^ 30

/-- Mathematical limit `2^31` for versioned counted-loop trip bounds. -/
def VersionCountLimit : Int := 2 ^ 31

end BuriKernel.Verification.LoopBounds
