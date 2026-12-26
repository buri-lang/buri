import BuriKernel.Verification.LayoutSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Value-Layout and RC-Header Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.layout.*`), which is invoked directly by
`middle::layout` at compile time:

1. `align_up_zero_identity`: aligning to `0` returns the input offset unchanged.
2. `align_up_sound`: for every non-overflowing offset and power-of-two
   alignment, `layout.align_up` returns the exact smallest multiple of
   `alignment` at or above `byteOffset`.
3. `tagged_enum_layout_sound`: `layout.tagged_enum_layout` guarantees tag and
   payload never overlap, payload is naturally aligned, and total size is a
   multiple of the enum's overall alignment.
4. `record_layout_sound`: `layout.record_layout` guarantees every field is
   naturally aligned, non-overlapping in declaration order, within total size,
   and total size is a multiple of the record's alignment.
5. `cap_pack_roundtrip`: packing a 61-bit payload capacity with the `shared`,
   `arena`, and `settled` flags and unpacking via `cap_payload` / `cap_is_*`
   recovers every field with zero bit collisions.
6. `rc_immortal_fixed_point` & `rc_dec_step_sound`: `IMMORTAL` (`u64::MAX`) is
   an exact fixed point of both increment and decrement and never triggers a
   free, while normal counts free if and only if `refCount == 1`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.layout
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Layout

/-! ## Helper Bit-Vector & Scalar Lemmas -/

private theorem u32_eq_of_bv_eq {leftVal rightVal : Std.U32}
    (hBv : leftVal.bv = rightVal.bv) : leftVal = rightVal := by
  cases leftVal; cases rightVal; simp at hBv; subst hBv; rfl

private theorem u64_eq_of_bv_eq {leftVal rightVal : Std.U64}
    (hBv : leftVal.bv = rightVal.bv) : leftVal = rightVal := by
  cases leftVal; cases rightVal; simp at hBv; subst hBv; rfl

private theorem bv32_align_up_properties
    (offsetBits alignBits : BitVec 32)
    (isNonZero : alignBits ≠ 0#32)
    (isPow2 : (alignBits &&& (alignBits - 1#32)) = 0#32)
    (noOverflow : offsetBits.toNat + (alignBits - 1#32).toNat < 2 ^ 32) :
    let alignedBits := (offsetBits + (alignBits - 1#32)) &&& ~~~(alignBits - 1#32)
    offsetBits.toNat ≤ alignedBits.toNat ∧
    alignedBits.toNat % alignBits.toNat = 0 ∧
    alignedBits.toNat < offsetBits.toNat + alignBits.toNat := by
  intro alignedBits
  have alignPos : 0 < alignBits.toNat := by
    by_contra notPos
    apply isNonZero
    apply BitVec.eq_of_toNat_eq
    have hZero : (0#32 : BitVec 32).toNat = 0 := rfl
    omega
  have maskVal : (alignBits - 1#32).toNat = alignBits.toNat - 1 := by
    rw [BitVec.toNat_sub_of_le]
    · rfl
    · change 1 ≤ alignBits.toNat
      omega
  have noWrapBv : BitVec.uaddOverflow offsetBits (alignBits - 1#32) = false := by
    unfold BitVec.uaddOverflow
    simp only [ge_iff_le, decide_eq_false_iff_not]
    omega
  have geBv : offsetBits ≤ alignedBits := by
    dsimp only [alignedBits]
    bv_decide
  have remZeroBv : alignedBits % alignBits = 0#32 := by
    dsimp only [alignedBits]
    bv_decide
  have leSumBv : alignedBits ≤ offsetBits + (alignBits - 1#32) := by
    dsimp only [alignedBits]
    bv_decide
  have geNat : offsetBits.toNat ≤ alignedBits.toNat := by
    simpa [BitVec.le_def] using geBv
  have remZeroNat : alignedBits.toNat % alignBits.toNat = 0 := by
    have hMod := congrArg BitVec.toNat remZeroBv
    simpa [BitVec.toNat_umod] using hMod
  have sumToNat : (offsetBits + (alignBits - 1#32)).toNat =
      offsetBits.toNat + (alignBits - 1#32).toNat := by
    rw [BitVec.toNat_add, Nat.mod_eq_of_lt noOverflow]
  have leSumNat : alignedBits.toNat ≤ offsetBits.toNat + (alignBits - 1#32).toNat := by
    have hLe : alignedBits.toNat ≤ (offsetBits + (alignBits - 1#32)).toNat := by
      simpa [BitVec.le_def] using leSumBv
    omega
  exact ⟨geNat, remZeroNat, by omega⟩

private theorem core_u32_checked_sub_one_zero :
    core.num.U32.checked_sub 0#u32 1#u32 = ok core.option.Option.None := by
  unfold core.num.U32.checked_sub core.num.U32.overflowing_sub
    rust_primitives.arithmetic.overflowing_sub_u32
    CoreModels.uoverflowing_sub
  simp [bind_ok]

private theorem core_u32_checked_sub_one_pos
    (alignment : Std.U32)
    (isPositive : 0 < alignment.val) :
    core.num.U32.checked_sub alignment 1#u32 =
      ok (core.option.Option.Some ⟨alignment.bv - 1#32⟩) := by
  unfold core.num.U32.checked_sub core.num.U32.overflowing_sub
    rust_primitives.arithmetic.overflowing_sub_u32
    CoreModels.uoverflowing_sub
  have hNeZero : alignment.val ≠ 0 := by omega
  simp [hNeZero, bind_ok]

private theorem core_u32_saturating_add_no_overflow
    (leftVal rightVal : Std.U32)
    (noOverflow : leftVal.val + rightVal.val < 2 ^ 32) :
    core.num.U32.saturating_add leftVal rightVal = ok ⟨leftVal.bv + rightVal.bv⟩ := by
  unfold core.num.U32.saturating_add rust_primitives.arithmetic.saturating_add_u32
  apply congrArg ok
  apply u32_eq_of_bv_eq
  unfold UScalar.saturating_add
  apply BitVec.eq_of_toNat_eq
  have hMax : UScalar.max UScalarTy.U32 = 2 ^ 32 - 1 := by
    rw [UScalar.max_UScalarTy_U32_eq, U32.max_eq]
    rfl
  have hMin : Min.min (UScalar.max UScalarTy.U32) (leftVal.val + rightVal.val) =
      leftVal.val + rightVal.val := by
    rw [hMax]
    omega
  rw [hMin]
  change (BitVec.ofNat 32 (leftVal.val + rightVal.val)).toNat = (leftVal.bv + rightVal.bv).toNat
  rw [BitVec.toNat_ofNat, BitVec.toNat_add]
  have hMod : (leftVal.val + rightVal.val) % 2 ^ 32 = leftVal.val + rightVal.val :=
    Nat.mod_eq_of_lt noOverflow
  exact hMod.trans (by
    change leftVal.bv.toNat + rightVal.bv.toNat = (leftVal.bv.toNat + rightVal.bv.toNat) % 2 ^ 32
    exact (Nat.mod_eq_of_lt noOverflow).symm)

/-! ## Section 1: `align_up` Soundness -/

/-- Aligning to `0` returns the input offset unchanged. -/
theorem align_up_zero_identity (byteOffset : Std.U32) :
    align_up byteOffset 0#u32 = ok byteOffset := by
  unfold align_up
  rw [core_u32_checked_sub_one_zero]
  simp [bind_ok]

/-- For every non-overflowing offset and power-of-two alignment, Hax-extracted
    `layout.align_up` succeeds and returns the exact smallest aligned offset. -/
theorem align_up_sound
    (byteOffset alignment : Std.U32)
    (isPow2 : IsPowerOfTwo32 alignment)
    (noOverflow : byteOffset.val + (alignment.val - 1) < 2 ^ 32) :
    ∃ alignedOffset : Std.U32,
      align_up byteOffset alignment = ok alignedOffset ∧
      AlignUpSpec byteOffset alignment alignedOffset := by
  have alignPos : 0 < alignment.val := by
    by_contra notPos
    apply isPow2.1
    apply BitVec.eq_of_toNat_eq
    change alignment.val = 0
    omega
  have maskVal : (⟨alignment.bv - 1#32⟩ : Std.U32).val = alignment.val - 1 := by
    change (alignment.bv - 1#32).toNat = alignment.val - 1
    rw [BitVec.toNat_sub_of_le]
    · rfl
    · change 1 ≤ alignment.val
      exact alignPos
  have hSub := core_u32_checked_sub_one_pos alignment alignPos
  have hAdd := core_u32_saturating_add_no_overflow byteOffset ⟨alignment.bv - 1#32⟩ (by omega)
  refine ⟨⟨(byteOffset.bv + (alignment.bv - 1#32)) &&& ~~~(alignment.bv - 1#32)⟩, ?_, ?_⟩
  · unfold align_up
    rw [hSub]
    simp only [bind_ok]
    rw [hAdd]
    simp only [bind_ok, lift]
    rfl
  · exact bv32_align_up_properties byteOffset.bv alignment.bv isPow2.1 isPow2.2 (by
      change byteOffset.val + (alignment.bv - 1#32).toNat < 2 ^ 32
      have : (alignment.bv - 1#32).toNat = alignment.val - 1 := maskVal
      omega)

/-! ## Section 2: `tagged_enum_layout` Soundness -/

/-- Hax-extracted `layout.tagged_enum_layout` places tag and payload without
    overlap, aligns the payload to `payloadAlign`, and pads the total size to a
    multiple of `max tagAlign payloadAlign`. -/
theorem tagged_enum_layout_sound
    (tagSize tagAlign payloadSize payloadAlign : Std.U32)
    (tagAlignPow2 : IsPowerOfTwo32 tagAlign)
    (payloadAlignPow2 : IsPowerOfTwo32 payloadAlign)
    (noOverflow :
      tagSize.val + payloadAlign.val + payloadSize.val + Nat.max tagAlign.val payloadAlign.val <
        2 ^ 32) :
    ∃ computed : TaggedEnumLayout,
      tagged_enum_layout tagSize tagAlign payloadSize payloadAlign = ok computed ∧
      TaggedEnumLayoutValid tagSize tagAlign payloadSize payloadAlign computed := by
  have tagAlignPos : 0 < tagAlign.val := by
    by_contra notPos
    apply tagAlignPow2.1
    apply BitVec.eq_of_toNat_eq
    change tagAlign.val = 0
    omega
  have payloadAlignPos : 0 < payloadAlign.val := by
    by_contra notPos
    apply payloadAlignPow2.1
    apply BitVec.eq_of_toNat_eq
    change payloadAlign.val = 0
    omega
  have hAlignChoice :
      ∃ overallAlign : Std.U32,
        (if tagAlign >= payloadAlign then ok tagAlign else ok payloadAlign) = ok overallAlign ∧
        overallAlign.val = Nat.max tagAlign.val payloadAlign.val ∧
        IsPowerOfTwo32 overallAlign := by
    by_cases hGe : tagAlign >= payloadAlign
    · have hGeNat : payloadAlign.val ≤ tagAlign.val := by
        simpa [UScalar.le_equiv] using hGe
      refine ⟨tagAlign, by simp [hGe], by simp [Nat.max_eq_left hGeNat], tagAlignPow2⟩
    · have hLtNat : tagAlign.val < payloadAlign.val := by
        have : ¬ (payloadAlign.val ≤ tagAlign.val) := by simpa [UScalar.le_equiv] using hGe
        omega
      refine ⟨payloadAlign, by simp [hGe], by simp [Nat.max_eq_right (Nat.le_of_lt hLtNat)], payloadAlignPow2⟩
  obtain ⟨overallAlign, hAlignEq, hAlignMax, hOverallPow2⟩ := hAlignChoice
  obtain ⟨payloadOffset, hPayloadEq, hPayloadSpec⟩ :=
    align_up_sound tagSize payloadAlign payloadAlignPow2 (by omega)
  have hPayloadEndNoOverflow : payloadOffset.val + payloadSize.val < 2 ^ 32 := by
    have := hPayloadSpec.2.2
    omega
  have hAddEnd := core_u32_saturating_add_no_overflow payloadOffset payloadSize hPayloadEndNoOverflow
  let unalignedEnd : Std.U32 := ⟨payloadOffset.bv + payloadSize.bv⟩
  have hUnalignedEndVal : unalignedEnd.val = payloadOffset.val + payloadSize.val := by
    change (payloadOffset.bv + payloadSize.bv).toNat = payloadOffset.val + payloadSize.val
    rw [BitVec.toNat_add]
    exact Nat.mod_eq_of_lt hPayloadEndNoOverflow
  obtain ⟨totalSize, hTotalSizeEq, hTotalSizeSpec⟩ :=
    align_up_sound unalignedEnd overallAlign hOverallPow2 (by
      have := hPayloadSpec.2.2
      omega)
  refine ⟨{ size := totalSize, align := overallAlign, payload_offset := payloadOffset }, ?_, ?_⟩
  · unfold tagged_enum_layout
    rw [hAlignEq]
    simp only [bind_ok]
    rw [hPayloadEq]
    simp only [bind_ok]
    rw [hAddEnd]
    simp only [bind_ok]
    rw [hTotalSizeEq]
    simp only [bind_ok]
  · refine ⟨hAlignMax, hPayloadSpec.1, hPayloadSpec.2.1, ?_, hTotalSizeSpec.2.1⟩
    have hSizeGe : unalignedEnd.val ≤ totalSize.val := hTotalSizeSpec.1
    change payloadOffset.val + payloadSize.val ≤ totalSize.val
    omega

/-! ## Section 3: `record_layout` Soundness -/

private theorem record_layout_loop_sound
    (fields : Slice (Std.U32 × Std.U32))
    (allPow2 : AllPowerOfTwoAligns fields.val)
    (remainingBound : Nat)
    (startIndex : Std.Usize)
    (currentEnd currentAlign : Std.U32)
    (accumOffsets : alloc.vec.Vec Std.U32)
    (hRemaining : fields.val.length - startIndex.val = remainingBound)
    (hIdxLe : startIndex.val ≤ fields.val.length)
    (hLenEq : accumOffsets.val.length = startIndex.val)
    (hAlignPow2 : IsPowerOfTwo32 currentAlign)
    (hNoOverflow :
      currentEnd.val + fieldListBound (fields.val.drop startIndex.val) +
        maxFieldAlign currentAlign.val (fields.val.drop startIndex.val) < 2 ^ 32)
    (hPrefixValid :
      ∀ (prevIdx : Nat) (prevEntry : Std.U32 × Std.U32) (prevOffset : Std.U32),
        prevIdx < startIndex.val →
        fields.val[prevIdx]? = some prevEntry →
        accumOffsets.val[prevIdx]? = some prevOffset →
        prevEntry.2.val ≤ currentAlign.val ∧
        prevOffset.val % prevEntry.2.val = 0 ∧
        prevOffset.val + prevEntry.1.val ≤ currentEnd.val)
    (hPrefixOrder :
      ∀ (prevIdx : Nat) (prevEntry : Std.U32 × Std.U32) (thisOff nextOff : Std.U32),
        prevIdx + 1 < startIndex.val →
        fields.val[prevIdx]? = some prevEntry →
        accumOffsets.val[prevIdx]? = some thisOff →
        accumOffsets.val[prevIdx + 1]? = some nextOff →
        thisOff.val + prevEntry.1.val ≤ nextOff.val) :
    SucceedsWith (record_layout_loop startIndex fields currentEnd currentAlign accumOffsets)
      fun outcome =>
        let finalEnd := outcome.1
        let finalAlign := outcome.2.1
        let finalOffsets := outcome.2.2
        finalOffsets.val.length = fields.val.length ∧
        IsPowerOfTwo32 finalAlign ∧
        finalEnd.val + finalAlign.val < 2 ^ 32 ∧
        (∀ (fieldIdx : Nat) (entry : Std.U32 × Std.U32) (fieldOff : Std.U32),
          fields.val[fieldIdx]? = some entry →
          finalOffsets.val[fieldIdx]? = some fieldOff →
          entry.2.val ≤ finalAlign.val ∧
          fieldOff.val % entry.2.val = 0 ∧
          fieldOff.val + entry.1.val ≤ finalEnd.val) ∧
        (∀ (fieldIdx : Nat) (entry : Std.U32 × Std.U32) (thisOff nextOff : Std.U32),
          fields.val[fieldIdx]? = some entry →
          finalOffsets.val[fieldIdx]? = some thisOff →
          finalOffsets.val[fieldIdx + 1]? = some nextOff →
          thisOff.val + entry.1.val ≤ nextOff.val) := by
  induction remainingBound generalizing startIndex currentEnd currentAlign accumOffsets with
  | zero =>
    have hDone : startIndex.val = fields.val.length := by omega
    have hDropNil : fields.val.drop startIndex.val = [] := by
      simp [hDone]
    unfold record_layout_loop
    rw [loop]
    apply succeedsWith_bind
    · unfold record_layout_loop.body
      apply succeedsWith_bind (slice_get_usize_spec fields startIndex)
      intro maybeField hGetField
      cases maybeField with
      | none =>
        apply succeedsWith_of_ok
        show ControlFlow.done (currentEnd, currentAlign, accumOffsets) =
          ControlFlow.done (currentEnd, currentAlign, accumOffsets)
        rfl
      | some entry =>
        have hLt : startIndex.val < fields.val.length := by
          have ⟨hLtField, _⟩ := List.getElem?_eq_some_iff.mp hGetField
          exact hLtField
        omega
    · intro stepOutcome hStepEq
      rw [← hStepEq]
      dsimp only
      apply succeedsWith_of_ok
      dsimp only
      refine ⟨by omega, hAlignPow2, ?_, ?_, ?_⟩
      · rw [hDropNil] at hNoOverflow
        simpa [fieldListBound, maxFieldAlign] using hNoOverflow
      · intro fieldIdx entry fieldOff hField hOff
        have ⟨hLtField, _⟩ := List.getElem?_eq_some_iff.mp hField
        exact hPrefixValid fieldIdx entry fieldOff (by omega) hField hOff
      · intro fieldIdx entry thisOff nextOff hField hThis hNext
        have ⟨hLtNext, _⟩ := List.getElem?_eq_some_iff.mp hNext
        exact hPrefixOrder fieldIdx entry thisOff nextOff (by omega) hField hThis hNext
  | succ remainingPrev ih =>
    have hInBounds : startIndex.val < fields.val.length := by omega
    let currentEntry := fields.val[startIndex.val]'hInBounds
    let fieldSize := currentEntry.1
    let fieldAlign := currentEntry.2
    have hFieldAt : fields.val[startIndex.val]? = some (fieldSize, fieldAlign) :=
      List.getElem?_eq_getElem hInBounds
    have hFieldAlignPow2 : IsPowerOfTwo32 fieldAlign :=
      allPow2 startIndex.val (fieldSize, fieldAlign) hFieldAt
    have hDropCons :
        fields.val.drop startIndex.val =
          (fieldSize, fieldAlign) :: fields.val.drop (startIndex.val + 1) :=
      List.drop_eq_getElem_cons hInBounds
    have hBoundExpanded :
        currentEnd.val + (fieldSize.val + fieldAlign.val +
          fieldListBound (fields.val.drop (startIndex.val + 1))) +
          maxFieldAlign (Nat.max currentAlign.val fieldAlign.val)
            (fields.val.drop (startIndex.val + 1)) < 2 ^ 32 := by
      rw [hDropCons] at hNoOverflow
      simpa [fieldListBound, maxFieldAlign] using hNoOverflow
    obtain ⟨placedOffset, hPlacedEq, hPlacedSpec⟩ :=
      align_up_sound currentEnd fieldAlign hFieldAlignPow2 (by omega)
    have hNextEndNoOverflow : placedOffset.val + fieldSize.val < 2 ^ 32 := by
      have := hPlacedSpec.2.2
      omega
    have hNextEndEq := core_u32_saturating_add_no_overflow placedOffset fieldSize hNextEndNoOverflow
    let nextEnd : Std.U32 := ⟨placedOffset.bv + fieldSize.bv⟩
    have hNextEndVal : nextEnd.val = placedOffset.val + fieldSize.val := by
      change (placedOffset.bv + fieldSize.bv).toNat = placedOffset.val + fieldSize.val
      rw [BitVec.toNat_add]
      exact Nat.mod_eq_of_lt hNextEndNoOverflow
    have hNextAlignChoice :
        ∃ nextAlign : Std.U32,
          (if fieldAlign > currentAlign then ok fieldAlign else ok currentAlign) = ok nextAlign ∧
          nextAlign.val = Nat.max currentAlign.val fieldAlign.val ∧
          IsPowerOfTwo32 nextAlign := by
      by_cases hGt : fieldAlign > currentAlign
      · have hGtNat : currentAlign.val < fieldAlign.val := by
          simpa [UScalar.lt_equiv] using hGt
        refine ⟨fieldAlign, by simp [hGt], by simp [Nat.max_eq_right (Nat.le_of_lt hGtNat)], hFieldAlignPow2⟩
      · have hLeNat : fieldAlign.val ≤ currentAlign.val := by
          have : ¬ (currentAlign.val < fieldAlign.val) := by simpa [UScalar.lt_equiv] using hGt
          omega
        refine ⟨currentAlign, by simp [hGt], by simp [Nat.max_eq_left hLeNat], hAlignPow2⟩
    obtain ⟨nextAlign, hNextAlignEq, hNextAlignMax, hNextAlignPow2⟩ := hNextAlignChoice
    have hIdxLtMax : startIndex.val < Usize.max := by
      have hSliceMax : fields.val.length ≤ Usize.max := fields.property
      omega
    have hNextIdxVal : (UScalar.saturating_add startIndex 1#usize).val = startIndex.val + 1 :=
      saturating_add_one_val startIndex hIdxLtMax
    unfold record_layout_loop
    rw [loop]
    apply succeedsWith_bind
      (firstPost := fun stepOutcome =>
        ∃ nextVec : alloc.vec.Vec Std.U32,
          nextVec.val = accumOffsets.val ++ [placedOffset] ∧
          stepOutcome =
            ControlFlow.cont (UScalar.saturating_add startIndex 1#usize, nextEnd, nextAlign, nextVec))
    · unfold record_layout_loop.body
      apply succeedsWith_bind (slice_get_usize_spec fields startIndex)
      intro maybeField hGetField
      cases maybeField with
      | none =>
        rw [hFieldAt] at hGetField
        cases hGetField
      | some entry =>
        have hEntryEq : entry = (fieldSize, fieldAlign) := by
          rw [hFieldAt] at hGetField
          exact Option.some.inj hGetField.symm
        subst hEntryEq
        change SucceedsWith
          (do
            let placed ← align_up currentEnd fieldAlign
            let offsets1 ← accumOffsets.push placed
            let end1 ← core.num.U32.saturating_add placed fieldSize
            let align1 ← if fieldAlign > currentAlign then ok fieldAlign else ok currentAlign
            let idx1 ← core.num.Usize.saturating_add startIndex 1#usize
            ok (ControlFlow.cont (idx1, end1, align1, offsets1))) _
        rw [hPlacedEq, bind_ok]
        apply succeedsWith_bind (vec_push_succeeds accumOffsets placedOffset)
        intro nextOffsets hPushVal
        rw [hNextEndEq, bind_ok, hNextAlignEq, bind_ok, saturating_add_usize_eq, bind_ok]
        apply succeedsWith_of_ok
        exact ⟨nextOffsets, hPushVal, rfl⟩
    · intro stepOutcome hStep
      obtain ⟨nextOffsets, hNextOffsetsVal, hStepEq⟩ := hStep
      rw [hStepEq]
      dsimp only
      exact ih (UScalar.saturating_add startIndex 1#usize) nextEnd nextAlign nextOffsets
        (by omega)
        (by omega)
        (by rw [hNextOffsetsVal]; simp [hLenEq, hNextIdxVal])
        hNextAlignPow2
        (by
          rw [hNextIdxVal, hNextEndVal, hNextAlignMax]
          have := hPlacedSpec.2.2
          omega)
        (by
          intro prevIdx prevEntry prevOffset hPrevLt hPrevField hPrevOff
          rw [hNextOffsetsVal] at hPrevOff
          by_cases hEqCur : prevIdx = startIndex.val
          · have hSubZero : prevIdx - accumOffsets.val.length = 0 := by omega
            have hFieldEq : fields.val[prevIdx]? = some (fieldSize, fieldAlign) := by
              simpa [hEqCur] using hFieldAt
            have hEntryEq : prevEntry = (fieldSize, fieldAlign) := by
              rw [hFieldEq] at hPrevField
              exact Option.some.inj hPrevField.symm
            have hOffEq : prevOffset = placedOffset := by
              rw [List.getElem?_append_right (by omega), hSubZero] at hPrevOff
              simpa using hPrevOff.symm
            have hPlacedEnd : nextEnd.val = placedOffset.val + fieldSize.val := hNextEndVal
            have hMaxAlign : nextAlign.val = Nat.max currentAlign.val fieldAlign.val := hNextAlignMax
            have hFieldLeMax : fieldAlign.val ≤ Nat.max currentAlign.val fieldAlign.val :=
              Nat.le_max_right _ _
            subst hEntryEq; subst hOffEq
            refine ⟨by rw [hMaxAlign]; exact hFieldLeMax, hPlacedSpec.2.1, by rw [hPlacedEnd]⟩
          · have hStrictlyEarlier : prevIdx < startIndex.val := by omega
            rw [List.getElem?_append_left (by omega)] at hPrevOff
            have hOld := hPrefixValid prevIdx prevEntry prevOffset hStrictlyEarlier hPrevField hPrevOff
            have hPlacedGe := hPlacedSpec.1
            have hPlacedEnd : nextEnd.val = placedOffset.val + fieldSize.val := hNextEndVal
            have hMaxAlign : nextAlign.val = Nat.max currentAlign.val fieldAlign.val := hNextAlignMax
            have hCurLeMax : currentAlign.val ≤ Nat.max currentAlign.val fieldAlign.val :=
              Nat.le_max_left _ _
            refine ⟨by omega, hOld.2.1, by omega⟩)
        (by
          intro prevIdx prevEntry thisOff nextOff hPrevLt hPrevField hThis hNext
          rw [hNextOffsetsVal] at hThis hNext
          have hThisLt : prevIdx < accumOffsets.val.length := by omega
          rw [List.getElem?_append_left hThisLt] at hThis
          by_cases hNextIsNew : prevIdx + 1 = startIndex.val
          · rw [List.getElem?_append_right (by omega)] at hNext
            have hSubZero : prevIdx + 1 - accumOffsets.val.length = 0 := by omega
            rw [hSubZero] at hNext
            have hNextEq : nextOff = placedOffset := by simpa using hNext.symm
            subst hNextEq
            have hOld := hPrefixValid prevIdx prevEntry thisOff (by omega) hPrevField hThis
            have hPlacedGe := hPlacedSpec.1
            omega
          · have hNextEarlier : prevIdx + 1 < startIndex.val := by omega
            rw [List.getElem?_append_left (by omega)] at hNext
            exact hPrefixOrder prevIdx prevEntry thisOff nextOff hNextEarlier hPrevField hThis hNext)

/-- **Headline Layout Theorem**: For any slice of `(fieldSize, fieldAlign)` with
    power-of-two alignments and non-overflowing cumulative size, whenever
    Hax-extracted `layout.record_layout` returns `ok computed`, `computed` is a
    valid, naturally aligned, non-overlapping ABI layout. -/
theorem record_layout_sound
    (fields : Slice (Std.U32 × Std.U32))
    (allPow2 : AllPowerOfTwoAligns fields.val)
    (noOverflow : fieldListBound fields.val + maxFieldAlign 1 fields.val < 2 ^ 32)
    (computed : RecordLayout)
    (hCompute : record_layout fields = ok computed) :
    RecordLayoutValid fields.val computed := by
  have onePow2 : IsPowerOfTwo32 1#u32 := by
    constructor <;> decide
  have hSucceeds : SucceedsWith (record_layout fields) (RecordLayoutValid fields.val) := by
    unfold record_layout
    unfold core.slice.Slice.len rust_primitives.slice.slice_length
    simp only [bind_ok]
    apply succeedsWith_bind
      (firstPost := fun emptyOffsets => emptyOffsets.val.length = 0)
    · unfold CoreModels.alloc.vec.Vec.with_capacity
      rw [vec_new_eq]
      apply succeedsWith_of_ok
      rfl
    · intro emptyOffsets hEmptyLen
      apply succeedsWith_bind
        (record_layout_loop_sound fields allPow2 fields.val.length 0#usize 0#u32 1#u32
          emptyOffsets
          (by simp)
          (by simp)
          hEmptyLen
          onePow2
          (by simpa using noOverflow)
          (by intro _ _ _ hLt; simp at hLt)
          (by intro _ _ _ _ hLt; simp at hLt))
      intro ⟨finalEnd, finalAlign, finalOffsets⟩ hLoopValid
      dsimp only at hLoopValid
      obtain ⟨hLenEq, hAlignPow2, hEndBound, hFieldsValid, hFieldsOrder⟩ := hLoopValid
      obtain ⟨totalSize, hTotalSizeEq, hTotalSizeSpec⟩ :=
        align_up_sound finalEnd finalAlign hAlignPow2 (by omega)
      change SucceedsWith
        (do
          let size ← align_up finalEnd finalAlign
          ok ({ size := size, align := finalAlign, offsets := finalOffsets } : RecordLayout))
        (RecordLayoutValid fields.val)
      rw [hTotalSizeEq, bind_ok]
      apply succeedsWith_of_ok
      dsimp only [RecordLayoutValid]
      refine ⟨hLenEq, hAlignPow2, ?_, hFieldsOrder, hTotalSizeSpec.2.1⟩
      intro fieldIdx entry fieldOff hField hOff
      have hValid := hFieldsValid fieldIdx entry fieldOff hField hOff
      have hSizeGe : finalEnd.val ≤ totalSize.val := hTotalSizeSpec.1
      exact ⟨hValid.1, hValid.2.1, by omega⟩
  exact hSucceeds.ofOk computed hCompute

/-! ## Section 4: RC Header `cap` Bit-Packing Roundtrip -/

private theorem u64_shl_i32_ok (value : Std.U64) (shiftAmt : Std.I32)
    (hNonNeg : 0 ≤ shiftAmt.val) (hLt : shiftAmt.toNat < 64) :
    (value <<< shiftAmt) = ok ⟨value.bv <<< shiftAmt.toNat⟩ := by
  change UScalar.shiftLeft_IScalar value shiftAmt = ok ⟨value.bv <<< shiftAmt.toNat⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  have hGe : shiftAmt.val ≥ 0 := hNonNeg
  have hLtInt : shiftAmt.val < 64 := by
    have hToNat : (shiftAmt.toNat : Int) = shiftAmt.val := Int.toNat_of_nonneg hNonNeg
    omega
  simp [hGe, hLtInt, BitVec.shiftLeft_eq]

private theorem cap_shared_flag_eq :
    CAP_SHARED_FLAG = ok ⟨(1#64 <<< 63)⟩ := by
  unfold CAP_SHARED_FLAG
  exact u64_shl_i32_ok 1#u64 63#i32 (by decide) (by decide)

private theorem cap_arena_flag_eq :
    CAP_ARENA_FLAG = ok ⟨(1#64 <<< 62)⟩ := by
  unfold CAP_ARENA_FLAG
  exact u64_shl_i32_ok 1#u64 62#i32 (by decide) (by decide)

private theorem cap_settled_flag_eq :
    CAP_SETTLED_FLAG = ok ⟨(1#64 <<< 61)⟩ := by
  unfold CAP_SETTLED_FLAG
  exact u64_shl_i32_ok 1#u64 61#i32 (by decide) (by decide)

private theorem cap_mask_eq :
    CAP_MASK = ok ⟨~~~(((1#64 <<< 63) ||| (1#64 <<< 62)) ||| (1#64 <<< 61))⟩ := by
  unfold CAP_MASK
  rw [cap_shared_flag_eq, cap_arena_flag_eq, cap_settled_flag_eq]
  simp only [bind_ok, lift]
  rfl

private theorem bv_cap_pack_roundtrip
    (payloadBits : BitVec 64) (isShared isArena isSettled : Bool)
    (fitsPayload : payloadBits < (1#64 <<< 61)) :
    let maskBv : BitVec 64 := ~~~(((1#64 <<< 63) ||| (1#64 <<< 62)) ||| (1#64 <<< 61))
    let w0 := payloadBits &&& maskBv
    let w1 := if isShared then w0 ||| (1#64 <<< 63) else w0
    let w2 := if isArena then w1 ||| (1#64 <<< 62) else w1
    let w3 := if isSettled then w2 ||| (1#64 <<< 61) else w2
    (w3 &&& maskBv) = payloadBits ∧
    ((w3 &&& (1#64 <<< 63)) != 0#64) = isShared ∧
    ((w3 &&& (1#64 <<< 62)) != 0#64) = isArena ∧
    ((w3 &&& (1#64 <<< 61)) != 0#64) = isSettled := by
  cases isShared <;> cases isArena <;> cases isSettled <;> bv_decide

/-- Packing any 61-bit payload byte count together with the `shared`, `arena`,
    and `settled` flags into a 64-bit header `cap` word and reading each field
    back via `cap_payload` / `cap_is_*` recovers the exact inputs with zero bit
    interference. -/
theorem cap_pack_roundtrip
    (payloadBytes : Std.U64)
    (isShared isArena isSettled : Bool)
    (fitsPayload : FitsInCapPayload payloadBytes) :
    ∃ headerWord : Std.U64,
      cap_pack payloadBytes isShared isArena isSettled = ok headerWord ∧
      cap_payload headerWord = ok payloadBytes ∧
      cap_is_shared headerWord = ok isShared ∧
      cap_is_arena headerWord = ok isArena ∧
      cap_is_settled headerWord = ok isSettled := by
  have payloadBvLt : payloadBytes.bv < (1#64 <<< 61) := by
    change payloadBytes.val < (1#64 <<< 61).toNat
    simpa [FitsInCapPayload] using fitsPayload
  have hBv := bv_cap_pack_roundtrip payloadBytes.bv isShared isArena isSettled payloadBvLt
  let maskBv : BitVec 64 := ~~~(((1#64 <<< 63) ||| (1#64 <<< 62)) ||| (1#64 <<< 61))
  let w0 : BitVec 64 := payloadBytes.bv &&& maskBv
  let w1 : BitVec 64 := if isShared then w0 ||| (1#64 <<< 63) else w0
  let w2 : BitVec 64 := if isArena then w1 ||| (1#64 <<< 62) else w1
  let w3 : BitVec 64 := if isSettled then w2 ||| (1#64 <<< 61) else w2
  refine ⟨⟨w3⟩, ?_, ?_, ?_, ?_, ?_⟩
  · unfold cap_pack
    rw [cap_mask_eq]
    cases isShared <;> cases isArena <;> cases isSettled <;>
      simp only [cap_shared_flag_eq, cap_arena_flag_eq, cap_settled_flag_eq,
        bind_ok, lift, Bool.false_eq_true, ↓reduceIte, w3, w2, w1, w0, maskBv] <;>
      rfl
  · unfold cap_payload
    rw [cap_mask_eq]
    simp only [bind_ok]
    apply congrArg ok
    apply u64_eq_of_bv_eq
    exact hBv.1
  · unfold cap_is_shared
    rw [cap_shared_flag_eq]
    simp only [bind_ok, lift]
    apply congrArg ok
    exact hBv.2.1
  · unfold cap_is_arena
    rw [cap_arena_flag_eq]
    simp only [bind_ok, lift]
    apply congrArg ok
    exact hBv.2.2.1
  · unfold cap_is_settled
    rw [cap_settled_flag_eq]
    simp only [bind_ok, lift]
    apply congrArg ok
    exact hBv.2.2.2

/-! ## Section 5: Immortal RC Sentinel Soundness -/

/-- `IMMORTAL` (`u64::MAX`) is an exact fixed point of both `rc_saturating_inc`
    and `rc_dec_step`, and never triggers a deallocation. -/
theorem rc_immortal_fixed_point :
    rc_saturating_inc IMMORTAL = ok IMMORTAL ∧
    rc_dec_step IMMORTAL = ok (IMMORTAL, false) := by
  constructor
  · unfold rc_saturating_inc core.num.U64.saturating_add
      rust_primitives.arithmetic.saturating_add_u64
    apply congrArg ok
    apply u64_eq_of_bv_eq
    unfold UScalar.saturating_add
    apply BitVec.eq_of_toNat_eq
    have hMax : UScalar.max UScalarTy.U64 = 2 ^ 64 - 1 := by
      rw [UScalar.max_UScalarTy_U64_eq, U64.max_eq]
      rfl
    have hImmVal : IMMORTAL.val = 2 ^ 64 - 1 := by
      unfold IMMORTAL core.num.U64.MAX
      rfl
    rw [hMax, hImmVal]
    have hOne : (1#u64).val = 1 := rfl
    rw [hOne]
    have hMin : Min.min (2 ^ 64 - 1) (2 ^ 64 - 1 + 1) = 2 ^ 64 - 1 := by omega
    rw [hMin]
    change (BitVec.ofNat 64 (2 ^ 64 - 1)).toNat = IMMORTAL.val
    rw [hImmVal, BitVec.toNat_ofNat]
    omega
  · unfold rc_dec_step
    simp

/-- `rc_dec_step` triggers a free if and only if `refCount == 1`, leaves
    `IMMORTAL` untouched, and decrements every finite positive count by 1. -/
theorem rc_dec_step_sound (refCount : Std.U64) :
    ∃ (nextCount : Std.U64) (shouldFree : Bool),
      rc_dec_step refCount = ok (nextCount, shouldFree) ∧
      (shouldFree = true ↔ refCount = 1#u64) ∧
      (refCount ≠ IMMORTAL → 1 ≤ refCount.val → nextCount.val + 1 = refCount.val) := by
  unfold rc_dec_step
  by_cases hImmortal : refCount = IMMORTAL
  · subst hImmortal
    refine ⟨IMMORTAL, false, by simp, ?_, ?_⟩
    · constructor
      · intro hFalse; exact Bool.noConfusion hFalse
      · intro hEq
        have hNe : IMMORTAL ≠ 1#u64 := by
          unfold IMMORTAL core.num.U64.MAX; decide
        exact False.elim (hNe hEq)
    · intro hNe; exact False.elim (hNe rfl)
  · by_cases hLeOne : refCount <= 1#u64
    · have hLeNat : refCount.val ≤ 1 := by simpa [UScalar.le_equiv] using hLeOne
      refine ⟨0#u64, decide (refCount = 1#u64), by simp [hImmortal, hLeOne], ?_, ?_⟩
      · simp
      · intro _ hGeOne
        have hEqOne : refCount.val = 1 := by omega
        simp [hEqOne]
    · have hGtOne : 1 < refCount.val := by
        have : ¬ (refCount.val ≤ 1) := by simpa [UScalar.le_equiv] using hLeOne
        omega
      refine ⟨⟨refCount.bv - 1#64⟩, false, ?_, ?_, ?_⟩
      · simp only [hImmortal, ↓reduceIte, hLeOne]
        unfold core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64
        simp only [bind_ok]
        rfl
      · constructor
        · intro hFalse; exact Bool.noConfusion hFalse
        · intro hEq
          have : refCount.val = 1 := by simp [hEq]
          omega
      · intro _ _
        change (refCount.bv - 1#64).toNat + 1 = refCount.val
        rw [BitVec.toNat_sub_of_le]
        · change refCount.val - 1 + 1 = refCount.val; omega
        · change 1 ≤ refCount.val; omega

end BuriKernel.Verification.Layout
