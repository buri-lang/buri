import BuriKernel.Verification.TailCallsSpec
import BuriKernel.Verification.GraphProofs
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Mutual Tail-Call Slot Assignment Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.tail_calls.*`), which is called directly by
`crates/middle/src/compiler/middle/tail_calls.rs::shared_slots`:

1. `find_unused_type_match_sound`: whenever `find_unused_type_match` returns
   `Some matched`, `matched` is in bounds of both `memberTypes` and `taken`,
   `taken[matched] = false`, and `memberTypes[matched] = targetTy`.
2. `match_existing_prefix_sound`: whenever `match_existing_prefix` succeeds
   with `true`, every slot in `existingTypes` is matched to a distinct unused
   member parameter of the exact same type, and `taken` records the exact set
   of matched parameter indices.
3. `match_member_slots_sound`: **Headline Issue #29 Prevention Theorem** —
   whenever Hax-extracted `tail_calls.match_member_slots` returns
   `Some (updatedTypes, filled)`, `ValidSlotAssignment` holds (exact prefix
   preservation, exact type match at every slot, and pairwise-distinct
   parameter assignment).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.tail_calls
open BuriKernel.Verification.Exhaustiveness
open BuriKernel.Verification.Graph

namespace BuriKernel.Verification.TailCalls

private theorem ok_usize_opt_inj {leftOpt rightOpt : core.option.Option Std.Usize}
    (hEq : (ok leftOpt : RustM (core.option.Option Std.Usize)) = ok rightOpt) :
    leftOpt = rightOpt := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_vec_bool_inj {leftVec rightVec : alloc.vec.Vec Bool}
    (hEq : (ok leftVec : RustM (alloc.vec.Vec Bool)) = ok rightVec) :
    leftVec = rightVec := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_prod_inj {α β : Type _} {leftPair rightPair : α × β}
    (hEq : (ok leftPair : RustM (α × β)) = ok rightPair) :
    leftPair = rightPair := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem usize_max_eq_pow : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

private theorem usize_lt_iff (left right : Std.Usize) :
    left < right ↔ left.val < right.val := by
  change left.bv < right.bv ↔ left.bv.toNat < right.bv.toNat
  exact BitVec.lt_def

private theorem slice_get_cases {α : Type _} (slice : Slice α) (idx : Std.Usize) :
    (∃ (hIn : idx.val < slice.val.length),
      core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT α) slice idx =
        ok (some (slice.val[idx.val]'hIn))) ∨
    (slice.val.length ≤ idx.val ∧
      core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT α) slice idx = ok none) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  by_cases hIn : idx.val < slice.val.length
  · have hLt : idx < Slice.len slice := by simpa [Slice.len] using hIn
    have hGetElem : slice[idx]? = some (slice.val[idx.val]'hIn) := by
      change slice.val[idx.val]? = some (slice.val[idx.val]'hIn)
      exact List.getElem?_eq_getElem hIn
    left
    refine ⟨hIn, ?_⟩
    simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]
  · have hNotLt : ¬ (idx < Slice.len slice) := by simpa [Slice.len] using hIn
    right
    refine ⟨Nat.le_of_not_lt hIn, ?_⟩
    simp only [hNotLt, ↓reduceIte]

private theorem slice_get_bool_or_spec (slice : Slice Bool) (idx : Std.Usize) (fallback : Bool) :
    ∃ flag : Bool,
      slice_get_bool_or slice idx fallback = ok flag ∧
      (flag = false → fallback = true →
        ∃ (hIn : idx.val < slice.val.length), slice.val[idx.val]'hIn = false) := by
  unfold slice_get_bool_or
  rcases slice_get_cases slice idx with ⟨hIn, hGet⟩ | ⟨_, hGet⟩
  · rw [hGet, bind_ok]
    exact ⟨slice.val[idx.val]'hIn, rfl, fun hF _ => ⟨hIn, hF⟩⟩
  · rw [hGet, bind_ok]
    exact ⟨fallback, rfl, fun hF hT => by rw [hT] at hF; cases hF⟩

private theorem find_unused_type_match_loop_sound
    (memberTypes : Slice Std.U32) (taken : Slice Bool) (targetTy : Std.U32) :
    ∀ (remaining : Nat) (paramIdx matched : Std.Usize),
      memberTypes.val.length - paramIdx.val = remaining →
      find_unused_type_match_loop paramIdx memberTypes taken targetTy = ok (some matched) →
      ∃ (hMemIn : matched.val < memberTypes.val.length)
        (hTakenIn : matched.val < taken.val.length),
        memberTypes.val[matched.val]'hMemIn = targetTy ∧
        taken.val[matched.val]'hTakenIn = false := by
  intro remaining
  induction remaining with
  | zero =>
    intro paramIdx matched hRem hLoop
    unfold find_unused_type_match_loop at hLoop
    rw [loop] at hLoop
    unfold find_unused_type_match_loop.body at hLoop
    rcases slice_get_cases memberTypes paramIdx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      dsimp only at hLoop
      rw [bind_ok] at hLoop
      cases ok_usize_opt_inj hLoop
  | succ prevRem ih =>
    intro paramIdx matched hRem hLoop
    have hIn : paramIdx.val < memberTypes.val.length := by omega
    have hIdxLtMax : paramIdx.val < Usize.max := by have := memberTypes.property; omega
    have hNextVal := saturating_add_one_val paramIdx hIdxLtMax
    unfold find_unused_type_match_loop at hLoop
    rw [loop] at hLoop
    unfold find_unused_type_match_loop.body at hLoop
    rcases slice_get_cases memberTypes paramIdx with ⟨hInM, hGetM⟩ | ⟨hOutM, _⟩
    · rw [hGetM, bind_ok] at hLoop
      dsimp only at hLoop
      obtain ⟨isTaken, hTakenEq, hTakenSpec⟩ := slice_get_bool_or_spec taken paramIdx true
      rw [hTakenEq, bind_ok] at hLoop
      cases isTaken with
      | true =>
        simp only [not_true_eq_false, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte] at hLoop
        rw [saturating_add_usize_eq, bind_ok, bind_ok] at hLoop
        exact ih (UScalar.saturating_add paramIdx 1#usize) matched (by omega) hLoop
      | false =>
        by_cases hTyEq : memberTypes.val[paramIdx.val]'hInM = targetTy
        · simp only [Bool.false_eq_true, not_false_eq_true, decide_true, Bool.true_and,
            hTyEq, ↓reduceIte] at hLoop
          rw [bind_ok] at hLoop
          have hMEq : paramIdx = matched := Option.some.inj (ok_usize_opt_inj hLoop)
          subst hMEq
          obtain ⟨hTIn, hTFalse⟩ := hTakenSpec rfl rfl
          exact ⟨hInM, hTIn, hTyEq, hTFalse⟩
        · simp only [Bool.false_eq_true, not_false_eq_true, decide_true, Bool.true_and,
            hTyEq, decide_false, ↓reduceIte] at hLoop
          rw [saturating_add_usize_eq, bind_ok, bind_ok] at hLoop
          exact ih (UScalar.saturating_add paramIdx 1#usize) matched (by omega) hLoop
    · omega

/-- **Unused-Match Soundness Theorem**: Whenever Hax-extracted
    `tail_calls.find_unused_type_match` returns `Some matched`, `matched` is
    in bounds of both `memberTypes` and `taken`, has `taken[matched] = false`,
    and has exact type `memberTypes[matched] = targetTy`. -/
theorem find_unused_type_match_sound
    (memberTypes : Slice Std.U32) (taken : Slice Bool) (targetTy : Std.U32) (matched : Std.Usize)
    (hFind : find_unused_type_match memberTypes taken targetTy = ok (some matched)) :
    ∃ (hMemIn : matched.val < memberTypes.val.length)
      (hTakenIn : matched.val < taken.val.length),
      memberTypes.val[matched.val]'hMemIn = targetTy ∧
      taken.val[matched.val]'hTakenIn = false :=
  find_unused_type_match_loop_sound memberTypes taken targetTy
    memberTypes.val.length 0#usize matched (by simp) hFind

private theorem match_existing_prefix_loop_sound
    (existingTypes memberTypes : Slice Std.U32) :
    ∀ (remaining : Nat) (slotIdx : Std.Usize)
      (accTaken outTaken : Slice Bool) (accFilled outFilled : alloc.vec.Vec Std.Usize),
      slotIdx.val ≤ existingTypes.val.length →
      existingTypes.val.length - slotIdx.val = remaining →
      accTaken.val.length = memberTypes.val.length →
      accFilled.val.length = slotIdx.val →
      (∀ pos (hPos : pos < accFilled.val.length) (hOld : pos < existingTypes.val.length),
        ∃ (hMem : (accFilled.val[pos]'hPos).val < memberTypes.val.length),
          memberTypes.val[(accFilled.val[pos]'hPos).val]'hMem = existingTypes.val[pos]'hOld) →
      (∀ pos (hPos : pos < accFilled.val.length)
        (hTIn : (accFilled.val[pos]'hPos).val < accTaken.val.length),
        accTaken.val[(accFilled.val[pos]'hPos).val]'hTIn = true) →
      (∀ posA posB (hA : posA < accFilled.val.length) (hB : posB < accFilled.val.length),
        posA ≠ posB → (accFilled.val[posA]'hA).val ≠ (accFilled.val[posB]'hB).val) →
      match_existing_prefix_loop slotIdx existingTypes memberTypes accTaken accFilled =
        ok (true, outTaken, outFilled) →
      outTaken.val.length = memberTypes.val.length ∧
      outFilled.val.length = existingTypes.val.length ∧
      (∀ pos (hPos : pos < outFilled.val.length) (hOld : pos < existingTypes.val.length),
        ∃ (hMem : (outFilled.val[pos]'hPos).val < memberTypes.val.length),
          memberTypes.val[(outFilled.val[pos]'hPos).val]'hMem = existingTypes.val[pos]'hOld) ∧
      (∀ pos (hPos : pos < outFilled.val.length)
        (hTIn : (outFilled.val[pos]'hPos).val < outTaken.val.length),
        outTaken.val[(outFilled.val[pos]'hPos).val]'hTIn = true) ∧
      (∀ posA posB (hA : posA < outFilled.val.length) (hB : posB < outFilled.val.length),
        posA ≠ posB → (outFilled.val[posA]'hA).val ≠ (outFilled.val[posB]'hB).val) := by
  intro remaining
  induction remaining with
  | zero =>
    intro slotIdx accTaken outTaken accFilled outFilled hLe hRem hTLen hFLen hMatch hMark hDistinct hLoop
    unfold match_existing_prefix_loop at hLoop
    rw [loop] at hLoop
    unfold match_existing_prefix_loop.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases existingTypes slotIdx with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      dsimp only at hLoop
      rw [bind_ok] at hLoop
      rcases Prod.mk.inj (ok_prod_inj hLoop) with ⟨_, hPair2⟩
      rcases Prod.mk.inj hPair2 with ⟨hT, hF⟩
      subst hT; subst hF
      have hSlotEq : slotIdx.val = existingTypes.val.length := by omega
      exact ⟨hTLen, by omega, hMatch, hMark, hDistinct⟩
  | succ prevRem ih =>
    intro slotIdx accTaken outTaken accFilled outFilled hLe hRem hTLen hFLen hMatch hMark hDistinct hLoop
    have hSlotIn : slotIdx.val < existingTypes.val.length := by omega
    have hIdxLtMax : slotIdx.val < Usize.max := by have := existingTypes.property; omega
    have hNextVal := saturating_add_one_val slotIdx hIdxLtMax
    unfold match_existing_prefix_loop at hLoop
    rw [loop] at hLoop
    unfold match_existing_prefix_loop.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases existingTypes slotIdx with ⟨hInE, hGetE⟩ | ⟨hOutE, _⟩
    · rw [hGetE, bind_ok] at hLoop
      dsimp only at hLoop
      obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
      obtain ⟨maybeMatched, hFindEq, hAfterFind⟩ := rustm_bind_eq_ok hBodyEq
      cases maybeMatched with
      | none =>
        dsimp only at hAfterFind
        have hCfEq : cfOutcome = ControlFlow.done (false, accTaken, accFilled) := by
          have hOpt := congrArg Option.ofRustM hAfterFind
          simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
        subst hCfEq
        rcases Prod.mk.inj (ok_prod_inj hAfterLoop) with ⟨hFalseTrue, _⟩
        cases hFalseTrue
      | some matched =>
        dsimp only at hAfterFind
        obtain ⟨hMemIn, hTakenIn, hTyEq, hTakenFalse⟩ :=
          find_unused_type_match_sound memberTypes accTaken (existingTypes.val[slotIdx.val]'hInE)
            matched hFindEq
        obtain ⟨⟨flipped, taken1⟩, hMarkEq, hAfterMark⟩ := rustm_bind_eq_ok hAfterFind
        have ⟨hT1Len, hT1Mono, hT1Set, _, _⟩ :=
          mark_bool_slot_sound accTaken matched flipped taken1 hMarkEq
        obtain ⟨filled1, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hAfterMark
        have hF1Val : filled1.val = accFilled.val ++ [matched] :=
          (vec_push_succeeds accFilled matched).ofOk filled1 hPushEq
        rw [saturating_add_usize_eq, bind_ok] at hAfterPush
        have hCfEq : cfOutcome =
            ControlFlow.cont (UScalar.saturating_add slotIdx 1#usize, taken1, filled1) := by
          have hOpt := congrArg Option.ofRustM hAfterPush
          simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
        subst hCfEq
        refine ih (UScalar.saturating_add slotIdx 1#usize) taken1 outTaken filled1 outFilled
          (by omega) (by omega) (by omega) (by simp [hF1Val, hFLen, hNextVal]) ?_ ?_ ?_ hAfterLoop
        · intro pos hPos hOld
          have hInApp : pos < (accFilled.val ++ [matched]).length := by simpa [hF1Val] using hPos
          have hElemEq : filled1.val[pos]'hPos = (accFilled.val ++ [matched])[pos]'hInApp := by
            simp [hF1Val]
          by_cases hOldPos : pos < accFilled.val.length
          · have hOldEl : filled1.val[pos]'hPos = accFilled.val[pos]'hOldPos := by
              rw [hElemEq, List.getElem_append_left hOldPos]
            obtain ⟨hM, hE⟩ := hMatch pos hOldPos hOld
            exact ⟨by rw [hOldEl]; exact hM, by simpa [hOldEl] using hE⟩
          · have hPosEq : pos = accFilled.val.length := by simp at hInApp; omega
            have hLastEl : filled1.val[pos]'hPos = matched := by
              rw [hElemEq]; subst hPosEq; simp
            refine ⟨by rw [hLastEl]; exact hMemIn, ?_⟩
            have hPosSlot : pos = slotIdx.val := by omega
            subst hPosSlot
            simpa [hLastEl] using hTyEq
        · intro pos hPos hTIn
          have hInApp : pos < (accFilled.val ++ [matched]).length := by simpa [hF1Val] using hPos
          have hElemEq : filled1.val[pos]'hPos = (accFilled.val ++ [matched])[pos]'hInApp := by
            simp [hF1Val]
          by_cases hOldPos : pos < accFilled.val.length
          · have hOldEl : filled1.val[pos]'hPos = accFilled.val[pos]'hOldPos := by
              rw [hElemEq, List.getElem_append_left hOldPos]
            have hOldTIn : (accFilled.val[pos]'hOldPos).val < accTaken.val.length := by
              rw [← hOldEl]; omega
            have hOldTrue := hMark pos hOldPos hOldTIn
            have hNewTrue := hT1Mono _ hOldTIn (by rw [← hOldEl]; exact hTIn) hOldTrue
            simpa [hOldEl] using hNewTrue
          · have hPosEq : pos = accFilled.val.length := by simp at hInApp; omega
            have hLastEl : filled1.val[pos]'hPos = matched := by
              rw [hElemEq]; subst hPosEq; simp
            simpa [hLastEl] using hT1Set (by rw [← hLastEl]; exact hTIn)
        · intro posA posB hA hB hNe
          have hInAppA : posA < (accFilled.val ++ [matched]).length := by simpa [hF1Val] using hA
          have hInAppB : posB < (accFilled.val ++ [matched]).length := by simpa [hF1Val] using hB
          have hElemA : filled1.val[posA]'hA = (accFilled.val ++ [matched])[posA]'hInAppA := by
            simp [hF1Val]
          have hElemB : filled1.val[posB]'hB = (accFilled.val ++ [matched])[posB]'hInAppB := by
            simp [hF1Val]
          by_cases hOldA : posA < accFilled.val.length <;> by_cases hOldB : posB < accFilled.val.length
          · rw [hElemA, hElemB, List.getElem_append_left hOldA, List.getElem_append_left hOldB]
            exact hDistinct posA posB hOldA hOldB hNe
          · have hPosBEq : posB = accFilled.val.length := by simp at hInAppB; omega
            have hValB : filled1.val[posB]'hB = matched := by rw [hElemB]; subst hPosBEq; simp
            have hValA : filled1.val[posA]'hA = accFilled.val[posA]'hOldA := by
              rw [hElemA, List.getElem_append_left hOldA]
            intro hEqM
            rw [hValA, hValB] at hEqM
            have hOldTrue := hMark posA hOldA (by omega)
            have hConflict : accTaken.val[matched.val]'hTakenIn = true := by
              simpa [hEqM] using hOldTrue
            rw [hTakenFalse] at hConflict; cases hConflict
          · have hPosAEq : posA = accFilled.val.length := by simp at hInAppA; omega
            have hValA : filled1.val[posA]'hA = matched := by rw [hElemA]; subst hPosAEq; simp
            have hValB : filled1.val[posB]'hB = accFilled.val[posB]'hOldB := by
              rw [hElemB, List.getElem_append_left hOldB]
            intro hEqM
            rw [hValA, hValB] at hEqM
            have hOldTrue := hMark posB hOldB (by omega)
            have hConflict : accTaken.val[matched.val]'hTakenIn = true := by
              simpa [← hEqM] using hOldTrue
            rw [hTakenFalse] at hConflict; cases hConflict
          · simp at hInAppA hInAppB; omega
    · omega

/-- **Prefix-Matching Soundness Theorem**: Whenever Hax-extracted
    `tail_calls.match_existing_prefix` succeeds with `true`, every slot in
    `existingTypes` maps to a distinct unused parameter of the exact same type. -/
theorem match_existing_prefix_sound
    (existingTypes memberTypes : Slice Std.U32)
    (initTaken outTaken : Slice Bool) (outFilled : alloc.vec.Vec Std.Usize)
    (hTakenLen : initTaken.val.length = memberTypes.val.length)
    (hPref : match_existing_prefix existingTypes memberTypes initTaken (emptyVec Std.Usize) =
      ok (true, outTaken, outFilled)) :
    outTaken.val.length = memberTypes.val.length ∧
    outFilled.val.length = existingTypes.val.length ∧
    (∀ pos (hPos : pos < outFilled.val.length) (hOld : pos < existingTypes.val.length),
      ∃ (hMem : (outFilled.val[pos]'hPos).val < memberTypes.val.length),
        memberTypes.val[(outFilled.val[pos]'hPos).val]'hMem = existingTypes.val[pos]'hOld) ∧
    (∀ pos (hPos : pos < outFilled.val.length)
      (hTIn : (outFilled.val[pos]'hPos).val < outTaken.val.length),
      outTaken.val[(outFilled.val[pos]'hPos).val]'hTIn = true) ∧
    (∀ posA posB (hA : posA < outFilled.val.length) (hB : posB < outFilled.val.length),
      posA ≠ posB → (outFilled.val[posA]'hA).val ≠ (outFilled.val[posB]'hB).val) :=
  match_existing_prefix_loop_sound existingTypes memberTypes
    existingTypes.val.length 0#usize initTaken outTaken (emptyVec Std.Usize) outFilled
    (by simp) (by simp) hTakenLen (by simp [emptyVec_val])
    (fun pos hPos _ => by simp [emptyVec_val] at hPos)
    (fun pos hPos _ => by simp [emptyVec_val] at hPos)
    (fun posA _ hA _ _ => by simp [emptyVec_val] at hA)
    hPref

private theorem slice_to_vec_u32_val (slice : Slice Std.U32) :
    ∃ vec : alloc.vec.Vec Std.U32,
      alloc.slice.Slice.to_vec core.U32.Insts.CoreCloneClone slice = ok vec ∧
      vec.val = slice.val := by
  have hMapM : ∀ (xs : List Std.U32),
      xs.mapM core.U32.Insts.CoreCloneClone.clone = ok xs := by
    intro xs
    induction xs with
    | nil => rfl
    | cons head tail ih =>
      simp only [List.mapM_cons, core.U32.Insts.CoreCloneClone.clone, bind_tc_ok, ih, pure]
  let outSeq : rust_primitives.sequence.Seq Std.U32 := Slice.from slice.val slice.property
  have hExt : rust_primitives.sequence.seq_extend core.U32.Insts.CoreCloneClone
      (emptyVec Std.U32) slice = ok outSeq := by
    dsimp only [rust_primitives.sequence.seq_extend, core.U32.Insts.CoreCloneClone]
    rw [hMapM slice.val, RustM.match.ok, emptyVec_val]
    simp only [List.nil_append, slice.property, ↓reduceDIte]
    rfl
  have hEmp : rust_primitives.sequence.seq_empty Std.U32 = ok (emptyVec Std.U32) := rfl
  unfold alloc.slice.Slice.to_vec alloc.slice.Dummy.to_vec alloc.vec.from_seq
  rw [hEmp, bind_ok, hExt, bind_ok]
  exact ⟨outSeq, rfl, slice_from_val slice.val slice.property⟩

private theorem match_member_slots_loop0_len (memberLen : Std.Usize) :
    ∀ (remaining : Nat) (initIdx : Std.Usize) (accVec outVec : alloc.vec.Vec Bool),
      initIdx.val ≤ memberLen.val →
      memberLen.val - initIdx.val = remaining →
      accVec.val.length = initIdx.val →
      match_member_slots_loop0 memberLen accVec initIdx = ok outVec →
      outVec.val.length = memberLen.val := by
  intro remaining
  induction remaining with
  | zero =>
    intro initIdx accVec outVec hLe hRem hLen hLoop
    have hNotLt : ¬ (initIdx < memberLen) := by
      intro hLt; have := (usize_lt_iff initIdx memberLen).mp hLt; omega
    unfold match_member_slots_loop0 at hLoop
    rw [loop] at hLoop
    unfold match_member_slots_loop0.body at hLoop
    dsimp only at hLoop
    simp only [hNotLt, ↓reduceIte, bind_ok] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq
    omega
  | succ prevRem ih =>
    intro initIdx accVec outVec hLe hRem hLen hLoop
    have hLt : initIdx < memberLen := (usize_lt_iff initIdx memberLen).mpr (by omega)
    unfold match_member_slots_loop0 at hLoop
    rw [loop] at hLoop
    unfold match_member_slots_loop0.body at hLoop
    dsimp only at hLoop
    simp only [hLt, ↓reduceIte] at hLoop
    obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
    obtain ⟨pushedVec, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hBodyEq
    have hPushVal : pushedVec.val = accVec.val ++ [false] :=
      (vec_push_succeeds accVec false).ofOk pushedVec hPushEq
    have hIdxLtMax : initIdx.val < Usize.max := by
      have hB := memberLen.hBounds; have hM := usize_max_eq_pow; omega
    have hNextVal := saturating_add_one_val initIdx hIdxLtMax
    rw [saturating_add_usize_eq, bind_ok] at hAfterPush
    have hCfEq : cfOutcome = ControlFlow.cont (pushedVec, UScalar.saturating_add initIdx 1#usize) := by
      have hOpt := congrArg Option.ofRustM hAfterPush
      simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
    subst hCfEq
    exact ih (UScalar.saturating_add initIdx 1#usize) pushedVec outVec
      (by omega) (by omega) (by simp [hPushVal, hLen, hNextVal]) hAfterLoop

private theorem match_member_slots_loop1_sound
    (existingTypes memberTypes : Slice Std.U32)
    (taken : alloc.vec.Vec Bool)
    (hTakenLen : taken.val.length = memberTypes.val.length) :
    ∀ (remaining : Nat) (paramIdx : Std.Usize)
      (accTypes outTypes : alloc.vec.Vec Std.U32)
      (accFilled outFilled : alloc.vec.Vec Std.Usize),
      memberTypes.val.length - paramIdx.val = remaining →
      ValidSlotAssignment existingTypes.val memberTypes.val accTypes.val accFilled.val →
      (∀ pos (hPos : pos < accFilled.val.length),
        (accFilled.val[pos]'hPos).val < paramIdx.val ∨
        ∃ (hTIn : (accFilled.val[pos]'hPos).val < taken.val.length),
          taken.val[(accFilled.val[pos]'hPos).val]'hTIn = true) →
      match_member_slots_loop1 paramIdx memberTypes taken accTypes accFilled =
        ok (outTypes, outFilled) →
      ValidSlotAssignment existingTypes.val memberTypes.val outTypes.val outFilled.val := by
  intro remaining
  induction remaining with
  | zero =>
    intro paramIdx accTypes outTypes accFilled outFilled hRem hValid _ hLoop
    unfold match_member_slots_loop1 at hLoop
    rw [loop] at hLoop
    unfold match_member_slots_loop1.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases memberTypes paramIdx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      dsimp only at hLoop
      rw [bind_ok] at hLoop
      rcases Prod.mk.inj (ok_prod_inj hLoop) with ⟨hT, hF⟩
      subst hT; subst hF
      exact hValid
  | succ prevRem ih =>
    intro paramIdx accTypes outTypes accFilled outFilled hRem hValid hDisj hLoop
    have hIn : paramIdx.val < memberTypes.val.length := by omega
    have hIdxLtMax : paramIdx.val < Usize.max := by have := memberTypes.property; omega
    have hNextVal := saturating_add_one_val paramIdx hIdxLtMax
    unfold match_member_slots_loop1 at hLoop
    rw [loop] at hLoop
    unfold match_member_slots_loop1.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases memberTypes paramIdx with ⟨hInM, hGetM⟩ | ⟨hOutM, _⟩
    · rw [hGetM, bind_ok] at hLoop
      dsimp only at hLoop
      obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
      rw [vec_deref_eq, bind_ok] at hBodyEq
      obtain ⟨isTaken, hTakenEq, hTakenSpec⟩ :=
        slice_get_bool_or_spec (vecAsSlice taken) paramIdx true
      rw [hTakenEq, bind_ok] at hBodyEq
      cases isTaken with
      | true =>
        simp only [↓reduceIte, bind_ok] at hBodyEq
        rw [saturating_add_usize_eq] at hBodyEq
        change (do
          let param_idx1 ← ok (UScalar.saturating_add paramIdx 1#usize)
          ok (ControlFlow.cont (param_idx1, accTypes, accFilled))) = ok cfOutcome at hBodyEq
        rw [bind_ok] at hBodyEq
        have hCfEq : cfOutcome =
            ControlFlow.cont (UScalar.saturating_add paramIdx 1#usize, accTypes, accFilled) := by
          have hOpt := congrArg Option.ofRustM hBodyEq
          simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
        subst hCfEq
        refine ih (UScalar.saturating_add paramIdx 1#usize) accTypes outTypes accFilled outFilled
          (by omega) hValid ?_ hAfterLoop
        intro pos hPos
        rcases hDisj pos hPos with hLt | hTr
        · exact Or.inl (by omega)
        · exact Or.inr hTr
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hBodyEq
        obtain ⟨⟨nextTypes, nextFilled⟩, hInnerEq, hContEq⟩ := rustm_bind_eq_ok hBodyEq
        obtain ⟨types2, hPushTEq, hAfterPushT⟩ := rustm_bind_eq_ok hInnerEq
        obtain ⟨filled2, hPushFEq, hPairEq⟩ := rustm_bind_eq_ok hAfterPushT
        rcases Prod.mk.inj (ok_prod_inj hPairEq) with ⟨hNT, hNF⟩
        subst hNT; subst hNF
        have hT2Val : types2.val = accTypes.val ++ [memberTypes.val[paramIdx.val]'hInM] :=
          (vec_push_succeeds accTypes _).ofOk types2 hPushTEq
        have hF2Val : filled2.val = accFilled.val ++ [paramIdx] :=
          (vec_push_succeeds accFilled paramIdx).ofOk filled2 hPushFEq
        rw [saturating_add_usize_eq] at hContEq
        change (do
          let param_idx1 ← ok (UScalar.saturating_add paramIdx 1#usize)
          ok (ControlFlow.cont (param_idx1, types2, filled2))) = ok cfOutcome at hContEq
        rw [bind_ok] at hContEq
        have hCfEq : cfOutcome =
            ControlFlow.cont (UScalar.saturating_add paramIdx 1#usize, types2, filled2) := by
          have hOpt := congrArg Option.ofRustM hContEq
          simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
        subst hCfEq
        obtain ⟨hTInSlice, hTakenFalse⟩ := hTakenSpec rfl rfl
        have hTInVec : paramIdx.val < taken.val.length := by simpa [vecAsSlice_val] using hTInSlice
        have hTakenFalseVec : taken.val[paramIdx.val]'hTInVec = false := by
          simpa [vecAsSlice_val] using hTakenFalse
        rcases hValid with ⟨hPrefLen, hPrefEq, hLenEq, hTypeAgree, hDistinct⟩
        have hNextValid :
            ValidSlotAssignment existingTypes.val memberTypes.val types2.val filled2.val := by
          refine ⟨by simp [hT2Val]; omega, ?_, by simp [hT2Val, hF2Val, hLenEq], ?_, ?_⟩
          · intro slotPos hOld hNew
            have hInOldAcc : slotPos < accTypes.val.length := by omega
            have hInApp : slotPos < (accTypes.val ++ [memberTypes.val[paramIdx.val]'hInM]).length := by
              simpa [hT2Val] using hNew
            have hEl : types2.val[slotPos]'hNew =
                (accTypes.val ++ [memberTypes.val[paramIdx.val]'hInM])[slotPos]'hInApp := by
              simp [hT2Val]
            rw [hEl, List.getElem_append_left hInOldAcc]
            exact hPrefEq slotPos hOld hInOldAcc
          · intro slotPos hSlot hType
            have hInAppF : slotPos < (accFilled.val ++ [paramIdx]).length := by simpa [hF2Val] using hSlot
            have hInAppT : slotPos < (accTypes.val ++ [memberTypes.val[paramIdx.val]'hInM]).length := by
              simpa [hT2Val] using hType
            have hElF : filled2.val[slotPos]'hSlot = (accFilled.val ++ [paramIdx])[slotPos]'hInAppF := by
              simp [hF2Val]
            have hElT : types2.val[slotPos]'hType =
                (accTypes.val ++ [memberTypes.val[paramIdx.val]'hInM])[slotPos]'hInAppT := by
              simp [hT2Val]
            by_cases hOldPos : slotPos < accFilled.val.length
            · have hFEl : filled2.val[slotPos]'hSlot = accFilled.val[slotPos]'hOldPos := by
                rw [hElF, List.getElem_append_left hOldPos]
              have hTEl : types2.val[slotPos]'hType = accTypes.val[slotPos]'(by omega) := by
                rw [hElT, List.getElem_append_left (by omega)]
              obtain ⟨hP, hEq⟩ := hTypeAgree slotPos hOldPos (by omega)
              exact ⟨by rw [hFEl]; exact hP, by rw [hTEl]; simpa [hFEl] using hEq⟩
            · have hPosEq : slotPos = accFilled.val.length := by simp at hInAppF; omega
              have hFEl : filled2.val[slotPos]'hSlot = paramIdx := by
                rw [hElF]; subst hPosEq; simp
              have hTEl : types2.val[slotPos]'hType = memberTypes.val[paramIdx.val]'hInM := by
                rw [hElT]; have hPosEqT : slotPos = accTypes.val.length := by omega
                subst hPosEqT; simp
              exact ⟨by rw [hFEl]; exact hInM, by rw [hTEl]; simp [hFEl]⟩
          · intro posA posB hA hB hNe
            have hInAppA : posA < (accFilled.val ++ [paramIdx]).length := by simpa [hF2Val] using hA
            have hInAppB : posB < (accFilled.val ++ [paramIdx]).length := by simpa [hF2Val] using hB
            have hElA : filled2.val[posA]'hA = (accFilled.val ++ [paramIdx])[posA]'hInAppA := by
              simp [hF2Val]
            have hElB : filled2.val[posB]'hB = (accFilled.val ++ [paramIdx])[posB]'hInAppB := by
              simp [hF2Val]
            by_cases hOldA : posA < accFilled.val.length <;> by_cases hOldB : posB < accFilled.val.length
            · rw [hElA, hElB, List.getElem_append_left hOldA, List.getElem_append_left hOldB]
              exact hDistinct posA posB hOldA hOldB hNe
            · have hPosBEq : posB = accFilled.val.length := by simp at hInAppB; omega
              have hValB : filled2.val[posB]'hB = paramIdx := by rw [hElB]; subst hPosBEq; simp
              have hValA : filled2.val[posA]'hA = accFilled.val[posA]'hOldA := by
                rw [hElA, List.getElem_append_left hOldA]
              intro hEqP
              rw [hValA, hValB] at hEqP
              rcases hDisj posA hOldA with hLt | ⟨hTIn, hTrue⟩
              · omega
              · have hConf : taken.val[paramIdx.val]'hTInVec = true := by simpa [hEqP] using hTrue
                rw [hTakenFalseVec] at hConf; cases hConf
            · have hPosAEq : posA = accFilled.val.length := by simp at hInAppA; omega
              have hValA : filled2.val[posA]'hA = paramIdx := by rw [hElA]; subst hPosAEq; simp
              have hValB : filled2.val[posB]'hB = accFilled.val[posB]'hOldB := by
                rw [hElB, List.getElem_append_left hOldB]
              intro hEqP
              rw [hValA, hValB] at hEqP
              rcases hDisj posB hOldB with hLt | ⟨hTIn, hTrue⟩
              · omega
              · have hConf : taken.val[paramIdx.val]'hTInVec = true := by simpa [← hEqP] using hTrue
                rw [hTakenFalseVec] at hConf; cases hConf
            · simp at hInAppA hInAppB; omega
        refine ih (UScalar.saturating_add paramIdx 1#usize) types2 outTypes filled2 outFilled
          (by omega) hNextValid ?_ hAfterLoop
        intro pos hPos
        have hInApp : pos < (accFilled.val ++ [paramIdx]).length := by simpa [hF2Val] using hPos
        have hEl : filled2.val[pos]'hPos = (accFilled.val ++ [paramIdx])[pos]'hInApp := by
          simp [hF2Val]
        by_cases hOldPos : pos < accFilled.val.length
        · have hOldEl : filled2.val[pos]'hPos = accFilled.val[pos]'hOldPos := by
            rw [hEl, List.getElem_append_left hOldPos]
          rcases hDisj pos hOldPos with hLt | ⟨hTIn, hTrue⟩
          · exact Or.inl (by rw [hOldEl]; omega)
          · exact Or.inr ⟨by rw [hOldEl]; exact hTIn, by simpa [hOldEl] using hTrue⟩
        · have hPosEq : pos = accFilled.val.length := by simp at hInApp; omega
          have hLastEl : filled2.val[pos]'hPos = paramIdx := by rw [hEl]; subst hPosEq; simp
          exact Or.inl (by rw [hLastEl]; omega)
    · omega

/-- **Headline Mutual Tail-Call Slot Assignment Theorem (Issue #29 Prevention)**:
    Whenever Hax-extracted `tail_calls.match_member_slots` succeeds with
    `Some (updatedTypes, filled)`:
    1. `existingTypes` is preserved as an exact prefix of `updatedTypes`.
    2. Every shared slot `j` has the exact type of member parameter `filled[j]`
       (preventing heap corruption from type-mismatched shared slots).
    3. Every slot maps to a distinct member parameter (no double-binding). -/
theorem match_member_slots_sound
    (existingTypes memberTypes : Slice Std.U32)
    (updatedTypes : alloc.vec.Vec Std.U32) (filled : alloc.vec.Vec Std.Usize)
    (hMatch : match_member_slots existingTypes memberTypes = ok (some (updatedTypes, filled))) :
    ValidSlotAssignment existingTypes.val memberTypes.val updatedTypes.val filled.val := by
  unfold match_member_slots core.slice.Slice.len rust_primitives.slice.slice_length at hMatch
  rw [bind_ok, vec_with_capacity_eq, bind_ok] at hMatch
  obtain ⟨taken1, hLoop0Eq, hAfterLoop0⟩ := rustm_bind_eq_ok hMatch
  have hTaken1Len : taken1.val.length = memberTypes.val.length := by
    have hL := match_member_slots_loop0_len memberTypes.len memberTypes.len.val 0#usize
      (emptyVec Bool) taken1 (by simp) (by simp) (by simp [emptyVec_val]) hLoop0Eq
    simpa [Slice.len] using hL
  obtain ⟨initTypes, hToVecEq, hInitTypesVal⟩ := slice_to_vec_u32_val existingTypes
  rw [hToVecEq, bind_ok, vec_with_capacity_eq, bind_ok] at hAfterLoop0
  obtain ⟨⟨derefSlice, derefBack⟩, hDerefEq, hAfterDeref⟩ := rustm_bind_eq_ok hAfterLoop0
  have hDerefSpec : derefSlice = vecAsSlice taken1 ∧
      (∀ u : Slice Bool, derefBack u = u) := by
    have hEq := hDerefEq.symm.trans (vec_deref_mut_eq taken1)
    rcases Prod.mk.inj (ok_prod_inj hEq) with ⟨hS, hB⟩
    exact ⟨hS, fun u => congrFun hB u⟩
  rcases hDerefSpec with ⟨hDerefSliceEq, hBackId⟩
  obtain ⟨⟨matchedOk, outTaken, filled1⟩, hPrefEq, hAfterPref⟩ := rustm_bind_eq_ok hAfterDeref
  rw [hDerefSliceEq] at hPrefEq
  cases matchedOk with
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hAfterPref
    have hOpt := congrArg Option.ofRustM hAfterPref
    simp [Option.ofRustM, RustM.match.ok] at hOpt
  | true =>
    simp only [↓reduceIte, hBackId] at hAfterPref
    have ⟨hOutTakenLen, hF1Len, hF1Match, hF1Mark, hF1Distinct⟩ :=
      match_existing_prefix_sound existingTypes memberTypes (vecAsSlice taken1) outTaken filled1
        (by simpa [vecAsSlice_val] using hTaken1Len) hPrefEq
    obtain ⟨⟨outTypes, outFilled⟩, hLoop1Eq, hSomeEq⟩ := rustm_bind_eq_ok hAfterPref
    have hSomePair : (outTypes, outFilled) = (updatedTypes, filled) := by
      have hOpt := congrArg Option.ofRustM hSomeEq
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    rcases Prod.mk.inj hSomePair with ⟨hUT, hUF⟩
    subst hUT; subst hUF
    have hInitValid :
        ValidSlotAssignment existingTypes.val memberTypes.val initTypes.val filled1.val := by
      refine ⟨by simp [hInitTypesVal], ?_, by simp [hInitTypesVal, hF1Len], ?_, hF1Distinct⟩
      · intro slotPos hOld hNew
        simp [hInitTypesVal]
      · intro slotPos hSlot hType
        have hOld : slotPos < existingTypes.val.length := by omega
        obtain ⟨hMem, hEq⟩ := hF1Match slotPos hSlot hOld
        exact ⟨hMem, by simpa [hInitTypesVal] using hEq.symm⟩
    refine match_member_slots_loop1_sound existingTypes memberTypes outTaken hOutTakenLen
      memberTypes.val.length 0#usize initTypes outTypes filled1 outFilled
      (by simp) hInitValid ?_ hLoop1Eq
    intro pos hPos
    obtain ⟨hMem, _⟩ := hF1Match pos hPos (by omega)
    exact Or.inr ⟨by omega, hF1Mark pos hPos (by omega)⟩

end BuriKernel.Verification.TailCalls
