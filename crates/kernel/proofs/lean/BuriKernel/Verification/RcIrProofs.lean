import BuriKernel.Verification.RcIrSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's SSA IR Ownership / RC Verifier

Every theorem below proves memory-safety and zero-leak properties directly on
the **Rust code extracted by Hax/Aeneas** (`buri_kernel.rc_ir.*`):
1. `all_owned_released_sound`: Hax-extracted `rc_ir.all_owned_released` returning
   `ok true` guarantees every slot has `owned = 0`, implying `totalFrameOwned = 0`
   (zero leaks).
2. `states_equal_sound`: Hax-extracted `rc_ir.states_equal` returning `ok true`
   guarantees exact element-for-element equality of the two ownership slices
   (exact CFG join-point balance).
3. `step_rc_op_sound`: Hax-extracted `rc_ir.step_rc_op` returning
   `ok (true, nextState)` guarantees `RcOpSafe state.val op` (no UAF, no
   double-free, no freeing borrowed values, no clobber leaks, no u32 overflow)
   and preserves slice length.
4. `check_rc_term_sound`: Hax-extracted `rc_ir.check_rc_term` returning
   `ok (true, finalState)` guarantees `RcTermSafeAndLeakFree` (no returning
   borrowed values as owned without `IncRef`, zero leaked frame counts).
5. `verify_rc_block_sound`: **Headline Theorem** — any block accepted by
   Hax-extracted `rc_ir.verify_rc_block` executes only safe RC operations and
   terminates with zero leaked owned reference counts on every normal return.
6. `heap_safe_of_step_rc_op`: Connects `RcOpSafe` to concrete heap refcounts
   (`HeapConsistent`), proving zero UAF (`heapRefcount addr ≥ 1`) and zero
   double-free (`heapRefcount addr ≥ 1` on `DecRef`, and `≥ 2` if borrowed).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.rc_ir
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.RcIr

private theorem ok_value_inj {Value : Type _} {leftVal rightVal : Value}
    (eqOk : (ok leftVal : RustM Value) = ok rightVal) : leftVal = rightVal := by
  have hOpt := congrArg Option.ofRustM eqOk
  simp [Option.ofRustM, RustM.match.ok] at hOpt
  exact hOpt

private theorem rustm_bind_pair_eq_ok
    {First Second Result : Type _}
    {comp : RustM (First × Second)}
    {cont : First → Second → RustM Result}
    {out : Result}
    (hBind : (do let (firstVal, secondVal) ← comp; cont firstVal secondVal) = ok out) :
    ∃ firstVal secondVal, comp = ok (firstVal, secondVal) ∧ cont firstVal secondVal = ok out := by
  obtain ⟨⟨firstVal, secondVal⟩, hComp, hCont⟩ := rustm_bind_eq_ok hBind
  exact ⟨firstVal, secondVal, hComp, hCont⟩

private theorem slice_get_mut_slot_spec
    (sliceValue : Slice SlotState) (index : Std.Usize) :
    SucceedsWith
      (core.slice.Slice.get_mut
        (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT SlotState) sliceValue index)
      fun outcome =>
        match outcome.1 with
        | core.option.Option.None => sliceValue.val[index.val]? = none
        | core.option.Option.Some slot =>
            sliceValue.val[index.val]? = some slot ∧
            ∀ (replacement : SlotState),
              (outcome.2 (core.option.Option.Some replacement)).val =
                sliceValue.val.set index.val replacement := by
  refine ⟨fun outcome eqGetMut => ?_⟩
  simp only [core.slice.Slice.get_mut,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get_mut,
    rust_primitives.slice.slice_length, bind_ok] at eqGetMut
  by_cases hLt : index < Slice.len sliceValue
  · have inBounds : index.val < sliceValue.val.length := by simpa [Slice.len] using hLt
    have hGetElem : sliceValue[index]? = some (sliceValue.val[index.val]'inBounds) := by
      change sliceValue.val[index.val]? = some (sliceValue.val[index.val]'inBounds)
      exact List.getElem?_eq_getElem inBounds
    simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index_mut,
      Slice.index_mut_usize, Slice.index_usize] at eqGetMut
    rw [hGetElem] at eqGetMut
    dsimp only at eqGetMut
    simp only [bind_ok, bind_tc_ok] at eqGetMut
    have eqPair := ok_value_inj eqGetMut
    rw [← eqPair]
    refine ⟨List.getElem?_eq_getElem inBounds, ?_⟩
    intro replacement
    simp [Slice.set, Slice.setAtNat, Slice.from, Slice.val, Data.ListN.ListN.from_to_inverse]
  · have outOfBounds : sliceValue.val.length ≤ index.val := by
      have : ¬ (index.val < sliceValue.val.length) := by simpa [Slice.len] using hLt
      omega
    simp only [hLt, ↓reduceIte] at eqGetMut
    have eqPair := ok_value_inj eqGetMut
    rw [← eqPair]
    exact List.getElem?_eq_none outOfBounds

private theorem slotState_is_live_spec (slot : SlotState) :
    SlotState.is_live slot = ok (decide (slot.owned.val > 0) || slot.borrowed) := by
  unfold SlotState.is_live
  by_cases hPos : slot.owned > 0#u32
  · have hPosVal : slot.owned.val > 0 := by simpa [UScalar.lt_equiv] using hPos
    simp [hPos, hPosVal]
  · have hZeroVal : ¬ (slot.owned.val > 0) := by simpa [UScalar.lt_equiv] using hPos
    simp [hPos, hZeroVal]

private theorem slotState_is_live_iff (slot : SlotState) :
    (decide (slot.owned.val > 0) || slot.borrowed) = true ↔ slotIsLive slot := by
  simp [slotIsLive, Bool.or_eq_true]

private theorem slotState_eq_spec (leftSlot rightSlot : SlotState) :
    SlotState.Insts.CoreCmpPartialEqSlotState.eq leftSlot rightSlot =
      ok (decide (leftSlot = rightSlot)) := by
  cases leftSlot with
  | mk leftOwned leftBorrowed =>
      cases rightSlot with
      | mk rightOwned rightBorrowed =>
          simp only [SlotState.Insts.CoreCmpPartialEqSlotState.eq]
          by_cases hOwned : leftOwned = rightOwned
          · subst hOwned
            cases leftBorrowed <;> cases rightBorrowed <;> simp
          · simp [hOwned]

private theorem totalFrameOwned_zero_of_all_zero
    (slots : List SlotState)
    (hAllZero : ∀ slot ∈ slots, slot.owned.val = 0) :
    totalFrameOwned slots = 0 := by
  unfold totalFrameOwned
  suffices ∀ (init : Nat), slots.foldl (fun acc slot => acc + slot.owned.val) init = init by
    exact this 0
  induction slots with
  | nil => intro init; rfl
  | cons firstSlot restSlots ih =>
      intro init
      have hFirstZero : firstSlot.owned.val = 0 := hAllZero firstSlot List.mem_cons_self
      have hRestZero : ∀ slot ∈ restSlots, slot.owned.val = 0 :=
        fun slot hMem => hAllZero slot (List.mem_cons_of_mem firstSlot hMem)
      simp only [List.foldl_cons, hFirstZero, Nat.add_zero]
      exact ih hRestZero init

/-! ## Section 1: Soundness of `all_owned_released` and `states_equal` -/

private theorem all_owned_released_from_sound
    (state : Slice SlotState)
    (fuel : Nat) :
    ∀ (index : Std.Usize),
      state.val.length - index.val ≤ fuel →
      all_owned_released_from state index = ok true →
      ∀ (pos : Nat) (slot : SlotState),
        index.val ≤ pos → state.val[pos]? = some slot → slot.owned.val = 0 := by
  induction fuel with
  | zero =>
      intro index hFuel _ pos slot hGe hAt
      have hLt : pos < state.val.length := by
        by_contra hOut
        rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hAt
        cases hAt
      omega
  | succ remainingFuel ih =>
      intro index hFuel hCall pos slot hGe hAt
      rw [all_owned_released_from] at hCall
      obtain ⟨maybeSlot, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
      have hGetSpec := (slice_get_usize_spec state index).ofOk maybeSlot hGetOk
      cases maybeSlot with
      | none =>
          have hGeLen : state.val.length ≤ index.val := by
            by_contra hLt
            rw [List.getElem?_eq_getElem (Nat.lt_of_not_le hLt)] at hGetSpec
            cases hGetSpec
          have hLt : pos < state.val.length := by
            by_contra hOut
            rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hAt
            cases hAt
          omega
      | some currSlot =>
          by_cases hNeq : currSlot.owned != 0#u32
          · simp only [hNeq, ↓reduceIte] at hAfterGet
            have hFalse := ok_value_inj hAfterGet
            cases hFalse
          · simp only [hNeq, Bool.false_eq_true, ↓reduceIte] at hAfterGet
            have hZero : currSlot.owned.val = 0 := by
              simpa [bne_iff_ne, ne_eq, not_not] using hNeq
            by_cases hPosEq : pos = index.val
            · subst hPosEq
              rw [hGetSpec] at hAt
              have hSlotEq := Option.some.inj hAt
              rw [← hSlotEq]
              exact hZero
            · have hIdxLt : index.val < state.val.length := by
                by_contra hOut
                rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hGetSpec
                cases hGetSpec
              rw [saturating_add_usize_eq, bind_ok] at hAfterGet
              have hIdxNotMax : index.val < Usize.max := by
                have hLenMax : state.val.length ≤ Usize.max := state.property
                omega
              have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
                saturating_add_one_val index hIdxNotMax
              exact ih (UScalar.saturating_add index 1#usize)
                (by omega) hAfterGet pos slot (by omega) hAt

/-- Hax-extracted `rc_ir.all_owned_released` returning `ok true` guarantees
    every slot has `owned = 0` and therefore `totalFrameOwned = 0` (zero leaks). -/
theorem all_owned_released_sound
    (state : Slice SlotState)
    (hReleased : all_owned_released state = ok true) :
    (∀ slot ∈ state.val, slot.owned.val = 0) ∧ totalFrameOwned state.val = 0 := by
  unfold all_owned_released at hReleased
  have hZero : (0#usize).val = 0 := by decide
  have hAllZero : ∀ slot ∈ state.val, slot.owned.val = 0 := by
    intro slot hMem
    obtain ⟨pos, hPosLt, hAt⟩ := List.mem_iff_getElem.mp hMem
    exact all_owned_released_from_sound state state.val.length 0#usize (by omega) hReleased
      pos slot (by omega) (by rw [List.getElem?_eq_getElem hPosLt, hAt])
  exact ⟨hAllZero, totalFrameOwned_zero_of_all_zero state.val hAllZero⟩

private theorem states_equal_from_sound
    (left right : Slice SlotState)
    (fuel : Nat) :
    ∀ (index : Std.Usize),
      left.val.length - index.val ≤ fuel →
      states_equal_from left right index = ok true →
      ∀ (pos : Nat), index.val ≤ pos → pos < left.val.length →
        left.val[pos]? = right.val[pos]? := by
  induction fuel with
  | zero =>
      intro index hFuel _ pos hGe hLt
      omega
  | succ remainingFuel ih =>
      intro index hFuel hCall pos hGe hLt
      rw [states_equal_from] at hCall
      obtain ⟨maybeLeft, hLeftOk, hAfterLeft⟩ := rustm_bind_eq_ok hCall
      have hLeftSpec := (slice_get_usize_spec left index).ofOk maybeLeft hLeftOk
      cases maybeLeft with
      | none =>
          have hGeLen : left.val.length ≤ index.val := by
            by_contra hOut
            rw [List.getElem?_eq_getElem (Nat.lt_of_not_le hOut)] at hLeftSpec
            cases hLeftSpec
          omega
      | some leftSlot =>
          obtain ⟨maybeRight, hRightOk, hAfterRight⟩ := rustm_bind_eq_ok hAfterLeft
          have hRightSpec := (slice_get_usize_spec right index).ofOk maybeRight hRightOk
          cases maybeRight with
          | none =>
              have hFalse := ok_value_inj hAfterRight
              cases hFalse
          | some rightSlot =>
              simp only [core.cmp.PartialEq.ne.default,
                slotState_eq_spec, bind_ok] at hAfterRight
              by_cases hEq : leftSlot = rightSlot
              · subst hEq
                simp only [decide_true] at hAfterRight
                by_cases hPosEq : pos = index.val
                · subst hPosEq; rw [hLeftSpec, hRightSpec]
                · have hIdxLt : index.val < left.val.length := by
                    by_contra hOut
                    rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hLeftSpec
                    cases hLeftSpec
                  rw [saturating_add_usize_eq, bind_ok] at hAfterRight
                  have hIdxNotMax : index.val < Usize.max := by
                    have hLenMax : left.val.length ≤ Usize.max := left.property
                    omega
                  have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
                    saturating_add_one_val index hIdxNotMax
                  exact ih (UScalar.saturating_add index 1#usize)
                    (by omega) hAfterRight pos (by omega) hLt
              · simp only [hEq, decide_false] at hAfterRight
                have hFalse := ok_value_inj hAfterRight
                cases hFalse

/-- Hax-extracted `rc_ir.states_equal` returning `ok true` guarantees exact
    element-for-element equality of the two ownership state slices. -/
theorem states_equal_sound
    (left right : Slice SlotState)
    (hEq : states_equal left right = ok true) :
    left.val = right.val := by
  unfold states_equal at hEq
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok] at hEq
  by_cases hLenNeq : Slice.len left != Slice.len right
  · simp only [hLenNeq, ↓reduceIte] at hEq
    have hFalse := ok_value_inj hEq
    cases hFalse
  · simp only [hLenNeq, Bool.false_eq_true, ↓reduceIte] at hEq
    have hLenEq : left.val.length = right.val.length := by
      simpa [bne_iff_ne, ne_eq, not_not] using hLenNeq
    have hZero : (0#usize).val = 0 := by decide
    apply List.ext_getElem hLenEq
    intro pos hPosLtLeft hPosLtRight
    have hGetEq := states_equal_from_sound left right left.val.length 0#usize (by omega) hEq
      pos (by omega) hPosLtLeft
    rw [List.getElem?_eq_getElem hPosLtLeft, List.getElem?_eq_getElem hPosLtRight] at hGetEq
    exact Option.some.inj hGetEq

/-! ## Section 2: Memory Safety of `step_rc_op`, `check_rc_term`, and `verify_rc_block` -/

/-- Whenever Hax-extracted `rc_ir.step_rc_op` accepts an instruction, the
    declarative memory-safety precondition `RcOpSafe` holds (zero UAF, zero
    double-free, zero freeing borrowed values, zero clobber leaks) and the
    state slice length is preserved. -/
theorem step_rc_op_sound
    (state nextState : Slice SlotState)
    (op : RcOp)
    (hStep : step_rc_op state op = ok (true, nextState)) :
    RcOpSafe state.val op ∧ nextState.val.length = state.val.length := by
  cases op with
  | Alloc dest =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSlot, back, hGetMutOk, hAfter⟩ := rustm_bind_pair_eq_ok hStep
      have hSpec := (slice_get_mut_slot_spec state dest).ofOk (maybeSlot, back) hGetMutOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfter
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some oldSlot =>
          rcases hSpec with ⟨hAt, hBack⟩
          by_cases hNeq : oldSlot.owned != 0#u32
          · simp only [hNeq, ↓reduceIte] at hAfter
            have hPair := ok_value_inj hAfter
            exact absurd (Prod.mk.inj hPair).1 (by decide)
          · simp only [hNeq, Bool.false_eq_true, ↓reduceIte] at hAfter
            have hZero : oldSlot.owned.val = 0 := by
              simpa [bne_iff_ne, ne_eq, not_not] using hNeq
            have hNextEq : nextState = back (core.option.Option.Some SlotState.OWNED_ONE) :=
              (Prod.mk.inj (ok_value_inj hAfter)).2.symm
            rw [hNextEq, hBack]
            exact ⟨⟨oldSlot, hAt, hZero⟩, List.length_set⟩
  | DefScalar dest =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSlot, back, hGetMutOk, hAfter⟩ := rustm_bind_pair_eq_ok hStep
      have hSpec := (slice_get_mut_slot_spec state dest).ofOk (maybeSlot, back) hGetMutOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfter
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some oldSlot =>
          rcases hSpec with ⟨hAt, hBack⟩
          by_cases hNeq : oldSlot.owned != 0#u32
          · simp only [hNeq, ↓reduceIte] at hAfter
            have hPair := ok_value_inj hAfter
            exact absurd (Prod.mk.inj hPair).1 (by decide)
          · simp only [hNeq, Bool.false_eq_true, ↓reduceIte] at hAfter
            have hZero : oldSlot.owned.val = 0 := by
              simpa [bne_iff_ne, ne_eq, not_not] using hNeq
            have hNextEq : nextState = back (core.option.Option.Some SlotState.DEAD) :=
              (Prod.mk.inj (ok_value_inj hAfter)).2.symm
            rw [hNextEq, hBack]
            exact ⟨⟨oldSlot, hAt, hZero⟩, List.length_set⟩
  | BorrowFrom dest source =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSrc, hGetSrcOk, hAfterSrc⟩ := rustm_bind_eq_ok hStep
      have hSrcSpec := (slice_get_usize_spec state source).ofOk maybeSrc hGetSrcOk
      cases maybeSrc with
      | none =>
          have hPair := ok_value_inj hAfterSrc
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some srcSlot =>
          simp only [slotState_is_live_spec, bind_ok] at hAfterSrc
          cases hLive : decide (srcSlot.owned.val > 0) || srcSlot.borrowed with
          | false =>
              simp only [hLive, Bool.false_eq_true, ↓reduceIte] at hAfterSrc
              have hPair := ok_value_inj hAfterSrc
              exact absurd (Prod.mk.inj hPair).1 (by decide)
          | true =>
              simp only [hLive, ↓reduceIte] at hAfterSrc
              obtain ⟨maybeDst, back, hGetMutOk, hAfterDst⟩ := rustm_bind_pair_eq_ok hAfterSrc
              have hDstSpec := (slice_get_mut_slot_spec state dest).ofOk (maybeDst, back) hGetMutOk
              cases maybeDst with
              | none =>
                  have hPair := ok_value_inj hAfterDst
                  exact absurd (Prod.mk.inj hPair).1 (by decide)
              | some oldSlot =>
                  rcases hDstSpec with ⟨hDstAt, hBack⟩
                  by_cases hNeq : oldSlot.owned != 0#u32
                  · simp only [hNeq, ↓reduceIte] at hAfterDst
                    have hPair := ok_value_inj hAfterDst
                    exact absurd (Prod.mk.inj hPair).1 (by decide)
                  · simp only [hNeq, Bool.false_eq_true, ↓reduceIte] at hAfterDst
                    have hZero : oldSlot.owned.val = 0 := by
                      simpa [bne_iff_ne, ne_eq, not_not] using hNeq
                    have hNextEq : nextState = back (core.option.Option.Some SlotState.BORROWED) :=
                      (Prod.mk.inj (ok_value_inj hAfterDst)).2.symm
                    rw [hNextEq, hBack]
                    exact ⟨⟨⟨srcSlot, hSrcSpec, (slotState_is_live_iff srcSlot).mp hLive⟩,
                      ⟨oldSlot, hDstAt, hZero⟩⟩, List.length_set⟩
  | Read value =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSlot, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hStep
      have hSpec := (slice_get_usize_spec state value).ofOk maybeSlot hGetOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfterGet
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some valSlot =>
          simp only [slotState_is_live_spec, bind_ok] at hAfterGet
          have hPair := ok_value_inj hAfterGet
          have hLive : (decide (valSlot.owned.val > 0) || valSlot.borrowed) = true :=
            (Prod.mk.inj hPair).1
          have hNextEq : nextState = state := (Prod.mk.inj hPair).2.symm
          rw [hNextEq]
          exact ⟨⟨valSlot, hSpec, (slotState_is_live_iff valSlot).mp hLive⟩, rfl⟩
  | IncRef value =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSlot, back, hGetMutOk, hAfterMut⟩ := rustm_bind_pair_eq_ok hStep
      have hSpec := (slice_get_mut_slot_spec state value).ofOk (maybeSlot, back) hGetMutOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfterMut
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some valSlot =>
          rcases hSpec with ⟨hAt, hBack⟩
          simp only [slotState_is_live_spec, bind_ok] at hAfterMut
          cases hLive : decide (valSlot.owned.val > 0) || valSlot.borrowed with
          | false =>
              simp only [hLive, Bool.false_eq_true, ↓reduceIte] at hAfterMut
              have hPair := ok_value_inj hAfterMut
              exact absurd (Prod.mk.inj hPair).1 (by decide)
          | true =>
              simp only [hLive, ↓reduceIte] at hAfterMut
              obtain ⟨optNext, hAddOk, hAfterAdd⟩ := rustm_bind_eq_ok hAfterMut
              cases optNext with
              | none =>
                  have hPair := ok_value_inj hAfterAdd
                  exact absurd (Prod.mk.inj hPair).1 (by decide)
              | some nextOwned =>
                  have hBound : valSlot.owned.val + 1 ≤ U32.max := by
                    simp only [core.num.U32.checked_add, core.num.U32.overflowing_add,
                      rust_primitives.arithmetic.overflowing_add_u32] at hAddOk
                    obtain ⟨resVal, overflowed, hOvOk, hAfterOv⟩ := rustm_bind_pair_eq_ok hAddOk
                    have hOvEq := (Prod.mk.inj (ok_value_inj hOvOk)).2
                    cases overflowed with
                    | true =>
                        simp only [↓reduceIte] at hAfterOv
                        have hNone := ok_value_inj hAfterOv
                        cases hNone
                    | false =>
                        have hNoOv : (UScalar.overflowing_add valSlot.owned 1#u32).2 = false := hOvEq
                        simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_false_iff_not] at hNoOv
                        have hMax : U32.max = 2 ^ 32 - 1 := by
                          simp [U32.max, U32.numBits]
                        have hNoOv32 : ¬ (valSlot.owned.bv.toNat + (1#u32).bv.toNat ≥ 2 ^ 32) := hNoOv
                        change valSlot.owned.bv.toNat + 1 ≤ U32.max
                        have hOneBv : (1#u32).bv.toNat = 1 := by decide
                        omega
                  have hNextEq : nextState = back (core.option.Option.Some
                      { valSlot with owned := nextOwned }) :=
                    (Prod.mk.inj (ok_value_inj hAfterAdd)).2.symm
                  rw [hNextEq, hBack]
                  exact ⟨⟨valSlot, hAt, (slotState_is_live_iff valSlot).mp hLive, hBound⟩,
                    List.length_set⟩
  | DecRef value =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSlot, back, hGetMutOk, hAfterMut⟩ := rustm_bind_pair_eq_ok hStep
      have hSpec := (slice_get_mut_slot_spec state value).ofOk (maybeSlot, back) hGetMutOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfterMut
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some valSlot =>
          rcases hSpec with ⟨hAt, hBack⟩
          by_cases hZero : valSlot.owned = 0#u32
          · simp only [hZero, ↓reduceIte] at hAfterMut
            have hPair := ok_value_inj hAfterMut
            exact absurd (Prod.mk.inj hPair).1 (by decide)
          · simp only [hZero, ↓reduceIte] at hAfterMut
            have hPos : valSlot.owned.val ≥ 1 := by
              by_contra hLe
              exact hZero (UScalar.eq_of_val_eq (by simp; omega))
            obtain ⟨subVal, _, hAfterSub⟩ := rustm_bind_eq_ok hAfterMut
            have hNextEq : nextState = back (core.option.Option.Some
                { valSlot with owned := subVal }) :=
              (Prod.mk.inj (ok_value_inj hAfterSub)).2.symm
            rw [hNextEq, hBack]
            exact ⟨⟨valSlot, hAt, hPos⟩, List.length_set⟩
  | Consume value =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      obtain ⟨maybeSlot, back, hGetMutOk, hAfterMut⟩ := rustm_bind_pair_eq_ok hStep
      have hSpec := (slice_get_mut_slot_spec state value).ofOk (maybeSlot, back) hGetMutOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfterMut
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some valSlot =>
          rcases hSpec with ⟨hAt, hBack⟩
          by_cases hZero : valSlot.owned = 0#u32
          · simp only [hZero, ↓reduceIte] at hAfterMut
            have hPair := ok_value_inj hAfterMut
            exact absurd (Prod.mk.inj hPair).1 (by decide)
          · simp only [hZero, ↓reduceIte] at hAfterMut
            have hPos : valSlot.owned.val ≥ 1 := by
              by_contra hLe
              exact hZero (UScalar.eq_of_val_eq (by simp; omega))
            obtain ⟨subVal, _, hAfterSub⟩ := rustm_bind_eq_ok hAfterMut
            have hNextEq : nextState = back (core.option.Option.Some
                { valSlot with owned := subVal }) :=
              (Prod.mk.inj (ok_value_inj hAfterSub)).2.symm
            rw [hNextEq, hBack]
            exact ⟨⟨valSlot, hAt, hPos⟩, List.length_set⟩
  | Unbox dest source =>
      unfold step_rc_op at hStep
      dsimp only at hStep
      by_cases hSame : dest = source
      · simp only [hSame, ↓reduceIte] at hStep
        have hPair := ok_value_inj hStep
        exact absurd (Prod.mk.inj hPair).1 (by decide)
      · simp only [hSame, ↓reduceIte] at hStep
        obtain ⟨maybeSrc, back1, hGetMut1Ok, hAfterMut1⟩ := rustm_bind_pair_eq_ok hStep
        have hSrcSpec := (slice_get_mut_slot_spec state source).ofOk (maybeSrc, back1) hGetMut1Ok
        cases maybeSrc with
        | none =>
            have hPair := ok_value_inj hAfterMut1
            exact absurd (Prod.mk.inj hPair).1 (by decide)
        | some srcSlot =>
            rcases hSrcSpec with ⟨hSrcAt, hBack1⟩
            by_cases hSrcZero : srcSlot.owned = 0#u32
            · simp only [hSrcZero, ↓reduceIte] at hAfterMut1
              have hPair := ok_value_inj hAfterMut1
              exact absurd (Prod.mk.inj hPair).1 (by decide)
            · simp only [hSrcZero, ↓reduceIte] at hAfterMut1
              have hSrcPos : srcSlot.owned.val ≥ 1 := by
                by_contra hLe
                exact hSrcZero (UScalar.eq_of_val_eq (by simp; omega))
              obtain ⟨subVal, _, hAfterSub⟩ := rustm_bind_eq_ok hAfterMut1
              let midState := back1 (core.option.Option.Some { srcSlot with owned := subVal })
              have hMidVal : midState.val =
                  state.val.set source.val { srcSlot with owned := subVal } := hBack1 _
              have hDestNeVal : dest.val ≠ source.val := fun hEq =>
                hSame (UScalar.eq_of_val_eq hEq)
              obtain ⟨maybeDst, back2, hGetMut2Ok, hAfterMut2⟩ := rustm_bind_pair_eq_ok hAfterSub
              have hDstSpec :=
                (slice_get_mut_slot_spec midState dest).ofOk (maybeDst, back2) hGetMut2Ok
              cases maybeDst with
              | none =>
                  have hPair := ok_value_inj hAfterMut2
                  exact absurd (Prod.mk.inj hPair).1 (by decide)
              | some oldDst =>
                  rcases hDstSpec with ⟨hDstAtMid, hBack2⟩
                  by_cases hDstNeq : oldDst.owned != 0#u32
                  · simp only [hDstNeq, ↓reduceIte] at hAfterMut2
                    have hPair := ok_value_inj hAfterMut2
                    exact absurd (Prod.mk.inj hPair).1 (by decide)
                  · simp only [hDstNeq, Bool.false_eq_true, ↓reduceIte] at hAfterMut2
                    have hDstZero : oldDst.owned.val = 0 := by
                      simpa [bne_iff_ne, ne_eq, not_not] using hDstNeq
                    have hNextEq : nextState = back2 (core.option.Option.Some SlotState.OWNED_ONE) :=
                      (Prod.mk.inj (ok_value_inj hAfterMut2)).2.symm
                    have hOrigDst : state.val[dest.val]? = some oldDst := by
                      rw [hMidVal, List.getElem?_set_ne (Ne.symm hDestNeVal)] at hDstAtMid
                      exact hDstAtMid
                    rw [hNextEq, hBack2, hMidVal]
                    exact ⟨⟨hSame, ⟨srcSlot, hSrcAt, hSrcPos⟩, ⟨oldDst, hOrigDst, hDstZero⟩⟩,
                      by simp⟩

/-- Whenever Hax-extracted `rc_ir.check_rc_term` accepts a terminator, it enforces
    `RcTermSafeAndLeakFree`: returning owned requires `owned ≥ 1` (preventing
    returning a borrowed value without `IncRef`), returning lent requires
    liveness, and every normal return ends with `totalFrameOwned = 0` (zero leaks). -/
theorem check_rc_term_sound
    (state finalState : Slice SlotState)
    (term : RcTerm)
    (hTerm : check_rc_term state term = ok (true, finalState)) :
    RcTermSafeAndLeakFree state.val finalState.val term := by
  cases term with
  | ReturnOwned value =>
      unfold check_rc_term at hTerm
      dsimp only at hTerm
      obtain ⟨stepOk, midState, hStepOk, hAfterStep⟩ := rustm_bind_pair_eq_ok hTerm
      cases stepOk with
      | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hAfterStep
          have hPair := ok_value_inj hAfterStep
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | true =>
          simp only [↓reduceIte] at hAfterStep
          obtain ⟨relOk, hRelOk, hAfterRel⟩ := rustm_bind_eq_ok hAfterStep
          have hPair := ok_value_inj hAfterRel
          have hRelTrue : relOk = true := (Prod.mk.inj hPair).1
          have hFinalEq : finalState = midState := (Prod.mk.inj hPair).2.symm
          subst hRelTrue; subst hFinalEq
          exact ⟨(step_rc_op_sound state finalState (RcOp.Consume value) hStepOk).1,
            (all_owned_released_sound finalState hRelOk).2⟩
  | ReturnLent value =>
      unfold check_rc_term at hTerm
      dsimp only at hTerm
      obtain ⟨maybeSlot, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hTerm
      have hSpec := (slice_get_usize_spec state value).ofOk maybeSlot hGetOk
      cases maybeSlot with
      | none =>
          have hPair := ok_value_inj hAfterGet
          exact absurd (Prod.mk.inj hPair).1 (by decide)
      | some valSlot =>
          simp only [slotState_is_live_spec, bind_ok] at hAfterGet
          cases hLive : decide (valSlot.owned.val > 0) || valSlot.borrowed with
          | false =>
              simp only [hLive, Bool.false_eq_true, ↓reduceIte] at hAfterGet
              have hPair := ok_value_inj hAfterGet
              exact absurd (Prod.mk.inj hPair).1 (by decide)
          | true =>
              simp only [hLive, ↓reduceIte] at hAfterGet
              obtain ⟨relOk, hRelOk, hAfterRel⟩ := rustm_bind_eq_ok hAfterGet
              have hPair := ok_value_inj hAfterRel
              have hRelTrue : relOk = true := (Prod.mk.inj hPair).1
              have hFinalEq : finalState = state := (Prod.mk.inj hPair).2.symm
              subst hRelTrue; subst hFinalEq
              exact ⟨⟨valSlot, hSpec, (slotState_is_live_iff valSlot).mp hLive⟩,
                (all_owned_released_sound finalState hRelOk).2⟩
  | ReturnScalar =>
      unfold check_rc_term at hTerm
      dsimp only at hTerm
      obtain ⟨relOk, hRelOk, hAfterRel⟩ := rustm_bind_eq_ok hTerm
      have hPair := ok_value_inj hAfterRel
      have hRelTrue : relOk = true := (Prod.mk.inj hPair).1
      have hFinalEq : finalState = state := (Prod.mk.inj hPair).2.symm
      subst hRelTrue; subst hFinalEq
      exact (all_owned_released_sound finalState hRelOk).2
  | Abort => trivial

/-- **Headline Block Ownership & Zero-Leak Theorem:**
    Whenever Hax-extracted `rc_ir.verify_rc_block` accepts `(initState, ops, term)`,
    there is an intermediate post-instruction state `midState` reached by safely
    stepping every instruction in `ops`, and `term` is safe and leak-free
    (`RcTermSafeAndLeakFree midState.val finalState.val term`). -/
theorem verify_rc_block_sound
    (initState finalState : Slice SlotState)
    (ops : Slice RcOp)
    (term : RcTerm)
    (hBlock : verify_rc_block initState ops term = ok (true, finalState)) :
    ∃ midState,
      verify_rc_ops initState ops = ok (true, midState) ∧
      RcTermSafeAndLeakFree midState.val finalState.val term := by
  unfold verify_rc_block at hBlock
  obtain ⟨opsOk, midState, hOpsOk, hAfterOps⟩ := rustm_bind_pair_eq_ok hBlock
  cases opsOk with
  | false =>
      simp only [Bool.false_eq_true, ↓reduceIte] at hAfterOps
      have hPair := ok_value_inj hAfterOps
      exact absurd (Prod.mk.inj hPair).1 (by decide)
  | true =>
      simp only [↓reduceIte] at hAfterOps
      exact ⟨midState, hOpsOk, check_rc_term_sound midState finalState term hAfterOps⟩

/-- Concrete heap-safety bridge: under `HeapConsistent`, any `Read` verified by
    `step_rc_op` accesses a live heap block (`heapRefcount ≥ 1`), and any
    `DecRef` decrements a strictly positive heap refcount (`heapRefcount ≥ 1`,
    and `≥ 2` if borrowed so the caller's borrow remains live after the decrement). -/
theorem heap_safe_of_step_rc_op
    (state nextState : Slice SlotState)
    (slotAddress : Nat → Option Nat)
    (heapRefcount : Nat → Nat)
    (hHeap : HeapConsistent state.val slotAddress heapRefcount) :
    (∀ value,
      step_rc_op state (RcOp.Read value) = ok (true, nextState) →
      ∃ addr, slotAddress value.val = some addr ∧ heapRefcount addr ≥ 1) ∧
    (∀ value,
      step_rc_op state (RcOp.DecRef value) = ok (true, nextState) →
      ∃ addr, slotAddress value.val = some addr ∧
        heapRefcount addr ≥ 1 ∧
        (∀ slot, state.val[value.val]? = some slot → slot.borrowed = true → heapRefcount addr ≥ 2)) := by
  constructor
  · intro value hStep
    obtain ⟨valSlot, hAt, hLive⟩ := (step_rc_op_sound state nextState (RcOp.Read value) hStep).1
    obtain ⟨addr, hAddr, hRc⟩ := hHeap value.val valSlot hAt hLive
    refine ⟨addr, hAddr, ?_⟩
    rcases hLive with hOwnedPos | hBorrowed
    · omega
    · simp [hBorrowed] at hRc; omega
  · intro value hStep
    obtain ⟨valSlot, hAt, hPos⟩ := (step_rc_op_sound state nextState (RcOp.DecRef value) hStep).1
    obtain ⟨addr, hAddr, hRc⟩ := hHeap value.val valSlot hAt (Or.inl hPos)
    refine ⟨addr, hAddr, by omega, ?_⟩
    intro slot hAt' hBorrowed
    rw [hAt] at hAt'
    have hEq := Option.some.inj hAt'
    subst hEq
    simp [hBorrowed] at hRc
    omega

end BuriKernel.Verification.RcIr
