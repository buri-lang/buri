import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's LLVM Function-Attribute Kernel

This file states the bit-level and lattice specifications for
`buri_kernel::llvm_attrs`, which is called directly by
`crates/llvm/src/compiler/backend/llvm/attrs.rs` to compute LLVM 21
`memory(...)`, `willreturn`, `mustprogress`, and `speculatable` attributes.

LLVM 21 encodes `MemoryEffects` as 2 bits per location:
- bits `0..1`: `ArgMem` (bit 0 = Ref, bit 1 = Mod)
- bits `2..3`: `InaccessibleMem` (bit 2 = Ref, bit 3 = Mod)
- bits `4..5`: `ErrnoMem` (bit 4 = Ref, bit 5 = Mod)
- bits `6..7`: `Other` (bit 6 = Ref, bit 7 = Mod)

Variable names are descriptive so readers unfamiliar with Lean can follow every
predicate directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.llvm_attrs

namespace BuriKernel.Verification.LlvmAttrs

/-- Shift amount (in bits) of each LLVM 21 `MemoryEffects` location. -/
def locationBitShift (location : Location) : Nat :=
  match location with
  | .ArgMem => 0
  | .InaccessibleMem => 2
  | .ErrnoMem => 4
  | .Other => 6

/-- Bitwise inclusion on `MemoryEffects`: every memory effect bit permitted by
    `smallerEffects` is also permitted by `largerEffects`. -/
def MemoryEffectsLe (smallerEffects largerEffects : MemoryEffects) : Prop :=
  (smallerEffects.bv &&& largerEffects.bv) = smallerEffects.bv

/-- Whether `effects` permits the `ModRef` access bits (`Ref` = 1, `Mod` = 2,
    `RefMod` = 3) at `location`. -/
def PermitsLocationAccess
    (effects : MemoryEffects)
    (location : Location)
    (accessBits : BitVec 64) : Prop :=
  let shiftedMask := accessBits <<< locationBitShift location
  (effects.bv &&& shiftedMask) = shiftedMask

/-- Componentwise order on observed emitted LLVM IR effects. -/
def ObservedLe (smaller larger : Observed) : Prop :=
  (smaller.allocates = true → larger.allocates = true) ∧
  (smaller.aborts = true → larger.aborts = true) ∧
  (smaller.opaque = true → larger.opaque = true) ∧
  (smaller.writes_args = true → larger.writes_args = true) ∧
  (smaller.reads_far = true → larger.reads_far = true) ∧
  (smaller.writes_far = true → larger.writes_far = true) ∧
  (smaller.may_diverge = true → larger.may_diverge = true) ∧
  (smaller.recurses = true → larger.recurses = true)

end BuriKernel.Verification.LlvmAttrs
