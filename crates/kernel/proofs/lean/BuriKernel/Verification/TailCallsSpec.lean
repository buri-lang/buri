import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Mutual Tail-Call Slot Assignment Kernel

This file states the declarative slot-typing and bijection invariants for
`buri_kernel::tail_calls`, which is called directly by
`crates/middle/src/compiler/middle/tail_calls.rs::shared_slots` (preventing
issue #29 heap corruption where two group members read one shared loop slot
at incompatible types).

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.tail_calls

namespace BuriKernel.Verification.TailCalls

/-- Soundness invariant for a matched shared-slot assignment `(updatedTypes, filled)`
    extending `existingTypes` with a group member's `memberTypes`:
    1. `existingTypes` is preserved as an exact prefix of `updatedTypes`.
    2. `updatedTypes.length = filled.length`.
    3. Every slot position `slotPos < filled.length` maps to an in-bounds member
       parameter `paramIdx = filled[slotPos] < memberTypes.length` with exact
       type agreement `updatedTypes[slotPos] = memberTypes[paramIdx]`.
    4. Distinct slot positions map to distinct member parameters (no parameter
       is double-bound). -/
def ValidSlotAssignment
    (existingTypes memberTypes updatedTypes : List Std.U32)
    (filled : List Std.Usize) : Prop :=
  existingTypes.length ≤ updatedTypes.length ∧
  (∀ slotPos (hOld : slotPos < existingTypes.length) (hNew : slotPos < updatedTypes.length),
    updatedTypes[slotPos]'hNew = existingTypes[slotPos]'hOld) ∧
  updatedTypes.length = filled.length ∧
  (∀ slotPos (hSlot : slotPos < filled.length) (hType : slotPos < updatedTypes.length),
    ∃ (hParam : (filled[slotPos]'hSlot).val < memberTypes.length),
      updatedTypes[slotPos]'hType = memberTypes[(filled[slotPos]'hSlot).val]'hParam) ∧
  (∀ posA posB (hA : posA < filled.length) (hB : posB < filled.length),
    posA ≠ posB → (filled[posA]'hA).val ≠ (filled[posB]'hB).val)

end BuriKernel.Verification.TailCalls
