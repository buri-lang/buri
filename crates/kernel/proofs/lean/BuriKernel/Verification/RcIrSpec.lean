import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's SSA IR Ownership / RC Verifier

This file defines the plain-English memory-safety and zero-leak specification
for Buri's linear / Perceus-style SSA IR ownership verifier (`buri_kernel.rc_ir`):
- **No use-after-free (UAF):** every read, borrow, or `IncRef` operates on a live slot.
- **No double-free / no freeing borrowed values:** every `DecRef`, `Consume`, or
  `Unbox` requires `owned ≥ 1` (never `0`, even when `borrowed = true`).
- **No clobbering owned values:** defining a slot (`Alloc`, `DefScalar`,
  `BorrowFrom`, `Unbox`) requires its previous `owned` count to be `0`.
- **Zero leaks on normal return:** every slot ends with `owned = 0`, so the sum
  of frame-owned reference counts (`totalFrameOwned`) is `0`.
-/

open buri_kernel.rc_ir

namespace BuriKernel.Verification.RcIr

instance : DecidableEq SlotState
  | ⟨leftOwned, leftBorrowed⟩, ⟨rightOwned, rightBorrowed⟩ =>
      if hOwned : leftOwned = rightOwned then
        if hBorrowed : leftBorrowed = rightBorrowed then
          isTrue (by rw [hOwned, hBorrowed])
        else
          isFalse (fun hEq => hBorrowed (by cases hEq; rfl))
      else
        isFalse (fun hEq => hOwned (by cases hEq; rfl))

/-- Whether an abstract slot is live (either frame-owned or caller-borrowed). -/
def slotIsLive (slot : SlotState) : Prop :=
  slot.owned.val > 0 ∨ slot.borrowed = true

/-- Total number of reference counts owned by the current function frame across
    all SSA value slots. Zero means no heap references are leaked. -/
def totalFrameOwned (slots : List SlotState) : Nat :=
  slots.foldl (fun acc slot => acc + slot.owned.val) 0

/-- Exact safety precondition for one abstract RC instruction `op` in state `slots`. -/
def RcOpSafe (slots : List SlotState) (op : RcOp) : Prop :=
  match op with
  | RcOp.Alloc dest =>
      ∃ (oldSlot : SlotState), slots[dest.val]? = some oldSlot ∧ oldSlot.owned.val = 0
  | RcOp.DefScalar dest =>
      ∃ (oldSlot : SlotState), slots[dest.val]? = some oldSlot ∧ oldSlot.owned.val = 0
  | RcOp.BorrowFrom dest source =>
      (∃ (srcSlot : SlotState), slots[source.val]? = some srcSlot ∧ slotIsLive srcSlot) ∧
      (∃ (oldSlot : SlotState), slots[dest.val]? = some oldSlot ∧ oldSlot.owned.val = 0)
  | RcOp.Read value =>
      ∃ (valSlot : SlotState), slots[value.val]? = some valSlot ∧ slotIsLive valSlot
  | RcOp.IncRef value =>
      ∃ (valSlot : SlotState),
        slots[value.val]? = some valSlot ∧
        slotIsLive valSlot ∧
        valSlot.owned.val + 1 ≤ Aeneas.Std.U32.max
  | RcOp.DecRef value =>
      ∃ (valSlot : SlotState), slots[value.val]? = some valSlot ∧ valSlot.owned.val ≥ 1
  | RcOp.Consume value =>
      ∃ (valSlot : SlotState), slots[value.val]? = some valSlot ∧ valSlot.owned.val ≥ 1
  | RcOp.Unbox dest source =>
      dest ≠ source ∧
      (∃ (srcSlot : SlotState), slots[source.val]? = some srcSlot ∧ srcSlot.owned.val ≥ 1) ∧
      (∃ (oldSlot : SlotState), slots[dest.val]? = some oldSlot ∧ oldSlot.owned.val = 0)

/-- Exact safety and zero-leak postcondition for a block terminator `term`. -/
def RcTermSafeAndLeakFree
    (preSlots postSlots : List SlotState) (term : RcTerm) : Prop :=
  match term with
  | RcTerm.ReturnOwned value =>
      (∃ (valSlot : SlotState), preSlots[value.val]? = some valSlot ∧ valSlot.owned.val ≥ 1) ∧
      totalFrameOwned postSlots = 0
  | RcTerm.ReturnLent value =>
      (∃ (valSlot : SlotState), preSlots[value.val]? = some valSlot ∧ slotIsLive valSlot) ∧
      totalFrameOwned postSlots = 0
  | RcTerm.ReturnScalar =>
      totalFrameOwned postSlots = 0
  | RcTerm.Abort =>
      True

/-- Every slot in a concrete heap state whose abstract frame count is positive
    or borrowed must point to a live heap block whose runtime refcount covers
    both the frame's owned count and any active caller borrow. -/
def HeapConsistent
    (slots : List SlotState)
    (slotAddress : Nat → Option Nat)
    (heapRefcount : Nat → Nat) : Prop :=
  ∀ (slotIndex : Nat) (slot : SlotState),
    slots[slotIndex]? = some slot →
    slotIsLive slot →
    ∃ (addr : Nat),
      slotAddress slotIndex = some addr ∧
      heapRefcount addr ≥ slot.owned.val + (if slot.borrowed then 1 else 0)

end BuriKernel.Verification.RcIr
