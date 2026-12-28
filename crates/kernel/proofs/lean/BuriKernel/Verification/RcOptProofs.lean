import BuriKernel.Verification.RcOptSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's RC Optimization & Packed-IR Cursor Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.rc_opt.*`), called directly by
`crates/middle/src/compiler/middle/{pairs.rs, unboxes.rs, slices.rs, ir/packed.rs}`:

1. `cancel_pair_preserves_refcount_floor`: whenever `can_cancel_rc_pair`
   returns `ok true`, `dist ≤ max_window`, no task boundary is crossed, no
   aliasing/read occurs, and any pre-cancellation refcount `rc ≥ 2` remains
   strictly positive (`rc - 1 ≥ 1`).
2. `step_rc_pair_scan_sound`: whenever `step_rc_pair_scan` returns
   `ok (some next_given)`, all pair-cancellation invariants hold, no use after
   `given` or dual-operand aliasing occurs, and `next_given = given || first_overlap`.
3. `sink_unbox_no_use_after_free`: whenever `can_sink_unbox_past` returns
   `ok true`, the source is neither modified nor released before the sunk
   `Unbox`, the destination is not read early, and no task boundary is crossed.
4. `reuse_slice_back_edge_unique_use`: whenever `can_reuse_slice_back_edge`
   returns `ok true`, the slice has a back edge and exact unique use count `1`.
5. `packed_take_span_in_bounds`: whenever `packed_take_span pos len total`
   returns `ok (some (start, next))`, `start = pos`, `next = pos + len`,
   `next ≤ total`, and `len > 0 → pos < next` (overflow-free, zero OOB).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.rc_opt
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.RcOpt

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_option_some_inj {α : Type _} {a b : α}
    (hEq : (ok (some a) : RustM (Option α)) = ok (some b)) : a = b :=
  Option.some.inj (ok_val_inj hEq)

private theorem option_try_branch_some {α : Type _} (x : α) :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (some x) =
      ok (core.ops.control_flow.ControlFlow.Continue x) := rfl

private theorem option_try_branch_none {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (none : Option α) =
      ok (core.ops.control_flow.ControlFlow.Break (none : Option core.convert.Infallible)) := rfl

private theorem option_from_residual {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual α
      (none : Option core.convert.Infallible) = ok (none : Option α) := rfl

private theorem checked_add_usize_some {x y z : Std.Usize}
    (hAdd : core.num.Usize.checked_add x y = ok (some z)) :
    z.val = x.val + y.val := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize] at hAdd
  obtain ⟨⟨resVal, overflowed⟩, hOvOk, hAfterOv⟩ := rustm_bind_eq_ok hAdd
  have hPairEq := ok_val_inj hOvOk
  have hResEq : resVal = (UScalar.overflowing_add x y).1 := (Prod.mk.inj hPairEq).1.symm
  have hOvEq : overflowed = (UScalar.overflowing_add x y).2 := (Prod.mk.inj hPairEq).2.symm
  cases overflowed with
  | true => simp at hAfterOv
  | false =>
    simp at hAfterOv
    have hZEq : z = resVal := hAfterOv.symm
    have hNoOv : (UScalar.overflowing_add x y).2 = false := hOvEq.symm
    simp only [UScalar.overflowing_add, BitVec.uaddOverflow,
      decide_eq_false_iff_not] at hNoOv
    rw [hZEq, hResEq]
    change (x.bv + y.bv).toNat = x.bv.toNat + y.bv.toNat
    rw [BitVec.toNat_add]
    exact Nat.mod_eq_of_lt (Nat.lt_of_not_ge hNoOv)

/-- **Theorem 1 (`cancel_pair_preserves_refcount_floor`)**:
    Whenever `can_cancel_rc_pair` returns `ok true`, `dist ≤ max_window`,
    no task boundary is crossed, no aliasing/read occurs, and any
    pre-cancellation refcount `rc ≥ 2` remains strictly positive (`rc - 1 ≥ 1`). -/
theorem cancel_pair_preserves_refcount_floor
    (dist maxWindow : Std.Usize)
    (crossesTask aliasesOrReads rcFloorGtOne : Bool)
    (hCancel : can_cancel_rc_pair dist maxWindow crossesTask aliasesOrReads rcFloorGtOne = ok true) :
    CancelRcPairValid dist maxWindow crossesTask aliasesOrReads rcFloorGtOne := by
  unfold can_cancel_rc_pair at hCancel
  have hBool := ok_val_inj hCancel
  simp only [Bool.and_eq_true, decide_eq_true_eq] at hBool
  rcases hBool with ⟨⟨⟨hDistLe, hNotTask⟩, hNotAlias⟩, hFloor⟩
  have hDistVal : dist.val ≤ maxWindow.val := by
    rwa [UScalar.le_equiv] at hDistLe
  have hTaskFalse : crossesTask = false := by
    cases crossesTask <;> simp_all
  have hAliasFalse : aliasesOrReads = false := by
    cases aliasesOrReads <;> simp_all
  refine ⟨hDistVal, hTaskFalse, hAliasFalse, hFloor, ?_⟩
  intro rc hRc
  omega

/-- **Theorem 2 (`step_rc_pair_scan_sound`)**:
    Whenever `step_rc_pair_scan` returns `ok (some nextGiven)`, the pair stays
    within `max_window`, does not cross a task boundary, preserves the refcount
    floor, forbids any use after `given = true` or dual-operand aliasing, and
    updates `nextGiven = given || firstOverlap`. -/
theorem step_rc_pair_scan_sound
    (dist maxWindow : Std.Usize)
    (crossesTask alreadyGiven firstOverlap secondOverlap rcFloorGtOne nextGiven : Bool)
    (hStep : step_rc_pair_scan dist maxWindow crossesTask alreadyGiven firstOverlap secondOverlap
      rcFloorGtOne = ok (some nextGiven)) :
    StepRcPairScanValid dist maxWindow crossesTask alreadyGiven firstOverlap secondOverlap
      rcFloorGtOne nextGiven := by
  unfold step_rc_pair_scan at hStep
  obtain ⟨b, hCan, hAfter⟩ := rustm_bind_eq_ok hStep
  cases b with
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hAfter
    cases ok_val_inj hAfter
  | true =>
    simp only [↓reduceIte] at hAfter
    have hNextEq : nextGiven = (alreadyGiven || firstOverlap) :=
      (ok_option_some_inj hAfter).symm
    have hValid :=
      cancel_pair_preserves_refcount_floor dist maxWindow crossesTask
        (firstOverlap && (alreadyGiven || secondOverlap)) rcFloorGtOne hCan
    rcases hValid with ⟨hDist, hTask, hNoAlias, hFloor, _⟩
    refine ⟨hDist, hTask, hFloor, ?_, ?_, hNextEq⟩
    · intro ⟨hFirst, hGiven⟩
      subst hFirst; subst hGiven
      simp at hNoAlias
    · intro ⟨hFirst, hSecond⟩
      subst hFirst; subst hSecond
      simp at hNoAlias

/-- **Theorem 3 (`sink_unbox_no_use_after_free`)**:
    Whenever `can_sink_unbox_past` returns `ok true`, the intervening
    instruction neither modifies nor releases the source box, does not read the
    unboxed destination early, and does not cross a task boundary. -/
theorem sink_unbox_no_use_after_free
    (modifiesSource releasesSource usesDest crossesTask : Bool)
    (hSink : can_sink_unbox_past modifiesSource releasesSource usesDest crossesTask = ok true) :
    SinkUnboxSafe modifiesSource releasesSource usesDest crossesTask := by
  unfold can_sink_unbox_past at hSink
  have hBool := ok_val_inj hSink
  cases modifiesSource <;> cases releasesSource <;> cases usesDest <;> cases crossesTask <;>
    simp_all [SinkUnboxSafe]

/-- **Theorem 4 (`reuse_slice_back_edge_unique_use`)**:
    Whenever `can_reuse_slice_back_edge` returns `ok true`, the slice feeds the
    loop header back edge and has exact unique use count `1`, preventing any
    aliasing live read. -/
theorem reuse_slice_back_edge_unique_use
    (hasBackEdge : Bool) (useCount : Std.Usize)
    (hReuse : can_reuse_slice_back_edge hasBackEdge useCount = ok true) :
    ReuseSliceBackEdgeSafe hasBackEdge useCount := by
  unfold can_reuse_slice_back_edge at hReuse
  have hBool := ok_val_inj hReuse
  simp only [Bool.and_eq_true, decide_eq_true_eq] at hBool
  rcases hBool with ⟨hEdge, hCount⟩
  refine ⟨hEdge, ?_⟩
  have hVal := congrArg UScalar.val hCount
  have hOne : (1#usize : Std.Usize).val = 1 := by decide
  omega

/-- **Theorem 5 (`packed_take_span_in_bounds`)**:
    Whenever `packed_take_span pos len total` returns `ok (some (start, next))`,
    `start = pos`, `next = pos + len` (no overflow), `next ≤ total` (zero OOB),
    and `0 < len → pos < next`. -/
theorem packed_take_span_in_bounds
    (pos len total start next : Std.Usize)
    (hSpan : packed_take_span pos len total = ok (some (start, next))) :
    PackedTakeSpanValid pos len total start next := by
  unfold packed_take_span at hSpan
  obtain ⟨oAdd, hAddOk, hSpan⟩ := rustm_bind_eq_ok hSpan
  cases oAdd with
  | none =>
    simp only [option_try_branch_none, option_from_residual, bind_ok] at hSpan
    cases ok_val_inj hSpan
  | some val =>
    simp only [option_try_branch_some, bind_ok] at hSpan
    have hValEq : val.val = pos.val + len.val := checked_add_usize_some hAddOk
    by_cases hLe : val ≤ total
    · simp only [hLe, ↓reduceIte] at hSpan
      have hPair := ok_option_some_inj hSpan
      have hStartEq : start = pos := (Prod.mk.inj hPair).1.symm
      have hNextEq : next = val := (Prod.mk.inj hPair).2.symm
      subst hStartEq; subst hNextEq
      unfold PackedTakeSpanValid
      have hLeVal : next.val ≤ total.val := hLe
      refine ⟨rfl, hValEq, hLeVal, ?_⟩
      intro hPos
      omega
    · simp only [hLe, ↓reduceIte] at hSpan
      cases ok_val_inj hSpan

end BuriKernel.Verification.RcOpt
