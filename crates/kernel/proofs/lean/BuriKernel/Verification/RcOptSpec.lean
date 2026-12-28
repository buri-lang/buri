import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's RC Optimization & Packed-IR Cursor Kernel

This file states the mathematical specifications for `buri_kernel::rc_opt`,
called directly by
`crates/middle/src/compiler/middle/{pairs.rs, unboxes.rs, slices.rs, ir/packed.rs}`:

1. `CancelRcPairValid`: safety conditions for intra-block `IncRef`/`DecRef`
   pair cancellation, ensuring the pair stays within `max_window`, does not
   cross a task boundary, has no aliasing/reading hazard, and keeps the
   reference count strictly positive (`rc ≥ 2 → rc - 1 ≥ 1`).
2. `StepRcPairScanValid`: single-instruction scanner invariant for
   `pairs::partner`, prohibiting any overlapping use after `given = true` or
   through two operands of the same instruction.
3. `SinkUnboxSafe`: safety conditions for sinking an `Unbox` past an
   intervening instruction without use-after-free, stale reads, or task
   boundary crossing.
4. `ReuseSliceBackEdgeSafe`: uniqueness condition for replacing a back-edge
   `ArraySlice` with an in-place loop offset without aliasing live reads.
5. `PackedTakeSpanValid`: exact, overflow-free, in-bounds cursor advancement
   for `ir/packed.rs::Reader` and `Store::get`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.rc_opt

namespace BuriKernel.Verification.RcOpt

/-- Mathematical safety specification for cancelling an `IncRef`/`DecRef` pair. -/
def CancelRcPairValid
    (dist maxWindow : Std.Usize)
    (crossesTask aliasesOrReads rcFloorGtOne : Bool) : Prop :=
  dist.val ≤ maxWindow.val ∧
  crossesTask = false ∧
  aliasesOrReads = false ∧
  rcFloorGtOne = true ∧
  (∀ rc : Nat, 2 ≤ rc → 1 ≤ rc - 1)

/-- Mathematical safety specification for one step of the `pairs::partner`
    cancellation scanner. -/
def StepRcPairScanValid
    (dist maxWindow : Std.Usize)
    (crossesTask alreadyGiven firstOverlap secondOverlap rcFloorGtOne nextGiven : Bool) : Prop :=
  dist.val ≤ maxWindow.val ∧
  crossesTask = false ∧
  rcFloorGtOne = true ∧
  ¬ (firstOverlap = true ∧ alreadyGiven = true) ∧
  ¬ (firstOverlap = true ∧ secondOverlap = true) ∧
  nextGiven = (alreadyGiven || firstOverlap)

/-- Mathematical safety specification for sinking an `Unbox` past an
    intervening instruction. -/
def SinkUnboxSafe
    (modifiesSource releasesSource usesDest crossesTask : Bool) : Prop :=
  modifiesSource = false ∧
  releasesSource = false ∧
  usesDest = false ∧
  crossesTask = false

/-- Mathematical non-aliasing specification for replacing a back-edge
    `ArraySlice` with an in-place loop offset. -/
def ReuseSliceBackEdgeSafe (hasBackEdge : Bool) (useCount : Std.Usize) : Prop :=
  hasBackEdge = true ∧ useCount.val = 1

/-- Mathematical bounds specification for `packed_take_span pos len total`. -/
def PackedTakeSpanValid (pos len total start next : Std.Usize) : Prop :=
  start = pos ∧
  next.val = pos.val + len.val ∧
  next.val ≤ total.val ∧
  (0 < len.val → pos.val < next.val)

end BuriKernel.Verification.RcOpt
