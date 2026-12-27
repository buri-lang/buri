import BuriKernel.Verification.DecisionSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Decision-Tree Grouping Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.decision.*`) and links them to the declarative
first-match-wins semantics in `DecisionSpec.lean`.

Main results:
1. `validate_heads_sound`: Hax-extracted `decision.validate_heads` guarantees
   `armHeads.length ≥ 2`, no `Any` head before the last arm, and exact agreement
   on `hasDefault`.
2. `check_collapse_column_sound`: Hax-extracted `decision.check_collapse_column`
   guarantees every refutable field pattern and every field binder lies in the
   chosen collapse column.
3. `valid_group_plan_preserves_first_match_wins`: **Headline Theorem** — any
   valid grouping plan produces the exact same first matching arm as linear
   source-order evaluation for every scrutinee head and every totality-
   respecting runtime guard/sub-pattern matcher.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.decision
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Decision

private theorem ok_value_inj {Value : Type _} {leftVal rightVal : Value}
    (eqOk : (ok leftVal : RustM Value) = ok rightVal) : leftVal = rightVal := by
  have hOpt := congrArg Option.ofRustM eqOk
  simp [Option.ofRustM, RustM.match.ok] at hOpt
  exact hOpt

private theorem decisionHead_is_any_spec (head : DecisionHead) :
    DecisionHead.is_any head = ok (decide (head = DecisionHead.Any)) := by
  cases head <;> rfl

/-! ## Section 1: Soundness of `validate_heads` and `check_collapse_column` -/

private theorem has_any_before_false_sound
    (heads : Slice DecisionHead)
    (limit : Std.Usize)
    (fuel : Nat) :
    ∀ (index : Std.Usize),
      limit.val - index.val ≤ fuel →
      limit.val ≤ heads.val.length →
      has_any_before heads index limit = ok false →
      ∀ (pos : Nat), index.val ≤ pos → pos < limit.val →
        heads.val[pos]? ≠ some DecisionHead.Any := by
  induction fuel with
  | zero =>
      intro index hFuel _ _ pos hGe hLt
      omega
  | succ remainingFuel ih =>
      intro index hFuel hLimitBound hCall pos hGe hLt
      rw [has_any_before] at hCall
      obtain ⟨rem, hSubOk, hAfterSub⟩ := rustm_bind_eq_ok hCall
      have hRemVal : rem.val = limit.val - index.val := by
        simp only [core.num.Usize.saturating_sub] at hSubOk
        have hEq := ok_value_inj hSubOk
        rw [← hEq]
        have hLimitBoundMax := limit.hBounds
        change (BitVec.ofNat UScalarTy.Usize.numBits (limit.val - index.val)).toNat =
          limit.val - index.val
        rw [BitVec.toNat_ofNat]
        exact Nat.mod_eq_of_lt (by omega)
      have hRemPos : rem.val ≠ 0 := by omega
      cases hRemEq : rem.val with
      | zero => exact absurd hRemEq hRemPos
      | succ remPred =>
          simp only [hRemEq] at hAfterSub
          have hIdxLtLimit : index.val < limit.val := by omega
          have hIdxLtLen : index.val < heads.val.length := Nat.lt_of_lt_of_le hIdxLtLimit hLimitBound
          obtain ⟨maybeHead, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hAfterSub
          have hGetSpec := (slice_get_usize_spec heads index).ofOk maybeHead hGetOk
          cases maybeHead with
          | none =>
              have hSome := List.getElem?_eq_getElem hIdxLtLen
              rw [hSome] at hGetSpec
              cases hGetSpec
          | some headVal =>
              have hStep :
                  headVal ≠ DecisionHead.Any ∧
                  (do
                    let i1 ← core.num.Usize.saturating_add index 1#usize
                    has_any_before heads i1 limit) = ok false := by
                cases headVal with
                | Any =>
                    have hFalse := ok_value_inj hAfterGet
                    cases hFalse
                | Tag _ => exact ⟨(by intro h; cases h), hAfterGet⟩
                | Int _ _ _ => exact ⟨(by intro h; cases h), hAfterGet⟩
                | Char _ => exact ⟨(by intro h; cases h), hAfterGet⟩
                | Boolean _ => exact ⟨(by intro h; cases h), hAfterGet⟩
                | Opaque _ => exact ⟨(by intro h; cases h), hAfterGet⟩
              rcases hStep with ⟨hIsAny, hRec⟩
              by_cases hAtIndex : pos = index.val
              · subst hAtIndex
                rw [hGetSpec]
                intro hEq
                exact hIsAny (Option.some.inj hEq)
              · rw [saturating_add_usize_eq, bind_ok] at hRec
                have hIdxNotMax : index.val < Usize.max := by
                  have hLenMax : heads.val.length ≤ Usize.max := heads.property
                  omega
                have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
                  saturating_add_one_val index hIdxNotMax
                exact ih (UScalar.saturating_add index 1#usize)
                  (by omega) hLimitBound hRec pos (by omega) hLt

/-- Hax-extracted `decision.validate_heads` guarantees at least 2 arms, no `Any`
    head before the final arm, and exact agreement on `hasDefault`. -/
theorem validate_heads_sound
    (heads : Slice DecisionHead)
    (hasDefault : Bool)
    (hValid : validate_heads heads = ok (core.option.Option.Some hasDefault)) :
    2 ≤ heads.val.length ∧
    (∀ (rowIndex : Nat), rowIndex < heads.val.length - 1 →
      heads.val[rowIndex]? ≠ some DecisionHead.Any) ∧
    ((heads.val[heads.val.length - 1]? = some DecisionHead.Any) ↔ hasDefault = true) := by
  unfold validate_heads at hValid
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok] at hValid
  have hLenVal : (Slice.len heads).val = heads.val.length := by simp [Slice.len]
  cases hLen : (Slice.len heads).val with
  | zero =>
      simp only [hLen] at hValid
      have hEq := ok_value_inj hValid
      cases hEq
  | succ predLen =>
      cases predLen with
      | zero =>
          simp only [hLen] at hValid
          have hEq := ok_value_inj hValid
          cases hEq
      | succ predPredLen =>
          have hAtLeastTwo : 2 ≤ heads.val.length := by omega
          simp only [hLen] at hValid
          obtain ⟨lastIdx, hSubOk, hAfterSub⟩ := rustm_bind_eq_ok hValid
          have hLastVal : lastIdx.val = heads.val.length - 1 := by
            simp only [core.num.Usize.saturating_sub] at hSubOk
            have hEq := ok_value_inj hSubOk
            rw [← hEq]
            have hOne : (1#usize).val = 1 := by decide
            have hLenBound := (Slice.len heads).hBounds
            change (BitVec.ofNat UScalarTy.Usize.numBits
              ((Slice.len heads).val - (1#usize).val)).toNat = heads.val.length - 1
            rw [BitVec.toNat_ofNat, hLenVal, hOne]
            exact Nat.mod_eq_of_lt (by omega)
          obtain ⟨foundAny, hAnyOk, hAfterAny⟩ := rustm_bind_eq_ok hAfterSub
          cases foundAny with
          | true =>
              simp only [↓reduceIte] at hAfterAny
              have hEq := ok_value_inj hAfterAny
              cases hEq
          | false =>
              simp only [Bool.false_eq_true, ↓reduceIte] at hAfterAny
              obtain ⟨maybeLast, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hAfterAny
              have hGetSpec := (slice_get_usize_spec heads lastIdx).ofOk maybeLast hGetOk
              have hLastLt : lastIdx.val < heads.val.length := by omega
              cases maybeLast with
              | none =>
                  have hSome := List.getElem?_eq_getElem hLastLt
                  rw [hSome] at hGetSpec
                  cases hGetSpec
              | some lastHead =>
                  simp only [decisionHead_is_any_spec, bind_ok] at hAfterGet
                  have hHasDefEq : decide (lastHead = DecisionHead.Any) = hasDefault := by
                    have hInj := ok_value_inj hAfterGet
                    cases hInj
                    rfl
                  refine ⟨hAtLeastTwo, ?_, ?_⟩
                  · intro rowIndex hLt
                    have hZero : (0#usize).val = 0 := by decide
                    exact has_any_before_false_sound heads lastIdx (heads.val.length - 1) 0#usize
                      (by omega) (by omega) hAnyOk rowIndex (by omega) (by omega)
                  · rw [← hLastVal, hGetSpec]
                    constructor
                    · intro hEq
                      have hHeadAny : lastHead = DecisionHead.Any := Option.some.inj hEq
                      rw [← hHasDefEq]
                      simp [hHeadAny]
                    · intro hDefTrue
                      rw [← hHasDefEq] at hDefTrue
                      have hHeadAny : lastHead = DecisionHead.Any := of_decide_eq_true hDefTrue
                      rw [hHeadAny]

private theorem all_equal_to_sound
    (cols : Slice Std.Usize)
    (expected : Std.Usize)
    (fuel : Nat) :
    ∀ (index : Std.Usize),
      cols.val.length - index.val ≤ fuel →
      all_equal_to cols expected index = ok true →
      ∀ (pos : Nat) (col : Std.Usize),
        index.val ≤ pos → cols.val[pos]? = some col → col = expected := by
  induction fuel with
  | zero =>
      intro index hFuel _ pos col hGe hAt
      have hLt : pos < cols.val.length := by
        by_contra hOut
        rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hAt
        cases hAt
      omega
  | succ remainingFuel ih =>
      intro index hFuel hCall pos col hGe hAt
      rw [all_equal_to] at hCall
      obtain ⟨maybeCol, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
      have hGetSpec := (slice_get_usize_spec cols index).ofOk maybeCol hGetOk
      cases maybeCol with
      | none =>
          have hGeLen : cols.val.length ≤ index.val := by
            by_contra hLt
            rw [List.getElem?_eq_getElem (Nat.lt_of_not_le hLt)] at hGetSpec
            cases hGetSpec
          have hLt : pos < cols.val.length := by
            by_contra hOut
            rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hAt
            cases hAt
          omega
      | some currCol =>
          dsimp only at hAfterGet
          rw [saturating_add_usize_eq, bind_ok] at hAfterGet
          obtain ⟨restOk, hRestOk, hAfterRest⟩ := rustm_bind_eq_ok hAfterGet
          have hAndTrue : (decide (currCol = expected) && restOk) = true :=
            ok_value_inj hAfterRest
          rw [Bool.and_eq_true] at hAndTrue
          have hCurrEq : currCol = expected := of_decide_eq_true hAndTrue.1
          have hRestTrue : restOk = true := hAndTrue.2
          subst hRestTrue
          by_cases hPosEq : pos = index.val
          · subst hPosEq
            rw [hGetSpec] at hAt
            exact (Option.some.inj hAt).symm.trans hCurrEq
          · have hIdxLt : index.val < cols.val.length := by
              by_contra hOut
              rw [List.getElem?_eq_none (Nat.le_of_not_lt hOut)] at hGetSpec
              cases hGetSpec
            have hIdxNotMax : index.val < Usize.max := by
              have hLenMax : cols.val.length ≤ Usize.max := cols.property
              omega
            have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
              saturating_add_one_val index hIdxNotMax
            exact ih (UScalar.saturating_add index 1#usize)
              (by omega) hRestOk pos col (by omega) hAt

/-- Hax-extracted `decision.check_collapse_column` guarantees that every
    refutable field pattern and every field binder sits in `chosenCol`. -/
theorem check_collapse_column_sound
    (chosenCol : Std.Usize)
    (refutableCols bindingCols : Slice Std.Usize)
    (hValid : check_collapse_column chosenCol refutableCols bindingCols = ok true) :
    (∀ col ∈ refutableCols.val, col = chosenCol) ∧
    (∀ col ∈ bindingCols.val, col = chosenCol) := by
  unfold check_collapse_column at hValid
  obtain ⟨refOk, hRefOk, hAfterRef⟩ := rustm_bind_eq_ok hValid
  obtain ⟨bindOk, hBindOk, hAfterBind⟩ := rustm_bind_eq_ok hAfterRef
  have hAndTrue : (refOk && bindOk) = true := ok_value_inj hAfterBind
  rw [Bool.and_eq_true] at hAndTrue
  rcases hAndTrue with ⟨rfl, rfl⟩
  have hZero : (0#usize).val = 0 := by decide
  constructor
  · intro col hMem
    obtain ⟨pos, hPosLt, hAt⟩ := List.mem_iff_getElem.mp hMem
    exact all_equal_to_sound refutableCols chosenCol refutableCols.val.length 0#usize
      (by omega) hRefOk pos col (by omega) (by rw [List.getElem?_eq_getElem hPosLt, hAt])
  · intro col hMem
    obtain ⟨pos, hPosLt, hAt⟩ := List.mem_iff_getElem.mp hMem
    exact all_equal_to_sound bindingCols chosenCol bindingCols.val.length 0#usize
      (by omega) hBindOk pos col (by omega) (by rw [List.getElem?_eq_getElem hPosLt, hAt])

/-! ## Section 2: First-Match-Wins Equivalence for Valid Group Plans -/

private theorem headMatchesArm_concrete
    (scrutineeHead armHead : DecisionHead)
    (hNotAny : armHead ≠ DecisionHead.Any) :
    headMatchesArm scrutineeHead armHead = decide (armHead = scrutineeHead) := by
  cases armHead with
  | Any => exact absurd rfl hNotAny
  | Tag _ => rfl
  | Int _ _ _ => rfl
  | Char _ => rfl
  | Boolean _ => rfl
  | Opaque _ => rfl

private theorem firstMatchingRow_append
    (armHeads : List DecisionHead)
    (armBodyMatches : Nat → Bool)
    (scrutineeHead : DecisionHead)
    (leftRows rightRows : List Nat) :
    firstMatchingRow armHeads armBodyMatches scrutineeHead (leftRows ++ rightRows) =
      match firstMatchingRow armHeads armBodyMatches scrutineeHead leftRows with
      | some found => some found
      | none => firstMatchingRow armHeads armBodyMatches scrutineeHead rightRows := by
  induction leftRows with
  | nil => rfl
  | cons rowIdx restRows ih =>
      simp only [List.cons_append, firstMatchingRow]
      cases armHeads[rowIdx]? with
      | none => exact ih
      | some armHead =>
          by_cases hMatch : headMatchesArm scrutineeHead armHead && armBodyMatches rowIdx
          · simp [hMatch]
          · simp [hMatch, ih]

private theorem firstMatchingRow_filter_matching
    (armHeads : List DecisionHead)
    (armBodyMatches : Nat → Bool)
    (scrutineeHead : DecisionHead)
    (rows : List Nat) :
    firstMatchingRow armHeads armBodyMatches scrutineeHead
        (rows.filter fun rowIdx =>
          match armHeads[rowIdx]? with
          | some armHead => headMatchesArm scrutineeHead armHead
          | none => false) =
      firstMatchingRow armHeads armBodyMatches scrutineeHead rows := by
  induction rows with
  | nil => rfl
  | cons rowIdx restRows ih =>
      simp only [List.filter_cons, firstMatchingRow]
      cases hHead : armHeads[rowIdx]? with
      | none =>
          simp [ih]
      | some armHead =>
          cases hHeadMatch : headMatchesArm scrutineeHead armHead with
          | false =>
              simp [hHeadMatch, ih]
          | true =>
              simp only [↓reduceIte, firstMatchingRow, hHead, hHeadMatch, Bool.true_and]
              cases armBodyMatches rowIdx <;> simp [ih]

private theorem strictlyIncreasing_lt_of_mem
    {firstIdx : Nat} {rest : List Nat}
    (hInc : StrictlyIncreasing (firstIdx :: rest)) :
    ∀ x ∈ rest, firstIdx < x := by
  induction rest generalizing firstIdx with
  | nil => intro _ hMem; cases hMem
  | cons secondIdx tail ih =>
      intro x hMem
      obtain ⟨hLt, hTailInc⟩ := hInc
      cases hMem with
      | head => exact hLt
      | tail _ hInTail => exact Nat.lt_trans hLt (ih hTailInc x hInTail)

private theorem sorted_unique_lists_equal
    (leftList rightList : List Nat)
    (hLeftInc : StrictlyIncreasing leftList)
    (hRightInc : StrictlyIncreasing rightList)
    (hSameMem : ∀ x, x ∈ leftList ↔ x ∈ rightList) :
    leftList = rightList := by
  induction leftList generalizing rightList with
  | nil =>
      cases rightList with
      | nil => rfl
      | cons r _ =>
          have hInLeft := (hSameMem r).mpr List.mem_cons_self
          cases hInLeft
  | cons l ls ih =>
      cases rightList with
      | nil =>
          have hInRight := (hSameMem l).mp List.mem_cons_self
          cases hInRight
      | cons r rs =>
          have hLEqR : l = r := by
            have hLInR := (hSameMem l).mp List.mem_cons_self
            have hRInL := (hSameMem r).mpr List.mem_cons_self
            cases hLInR with
            | head => rfl
            | tail _ hLInRs =>
                cases hRInL with
                | head => rfl
                | tail _ hRInLs =>
                    have h1 := strictlyIncreasing_lt_of_mem hRightInc l hLInRs
                    have h2 := strictlyIncreasing_lt_of_mem hLeftInc r hRInLs
                    omega
          subst hLEqR
          congr 1
          have hLsInc : StrictlyIncreasing ls := by
            cases ls with
            | nil => trivial
            | cons _ _ => exact hLeftInc.2
          have hRsInc : StrictlyIncreasing rs := by
            cases rs with
            | nil => trivial
            | cons _ _ => exact hRightInc.2
          apply ih rs hLsInc hRsInc
          intro x
          constructor
          · intro hXLs
            have hXNe : x ≠ l := Nat.ne_of_gt (strictlyIncreasing_lt_of_mem hLeftInc x hXLs)
            have hXInR := (hSameMem x).mp (List.mem_cons_of_mem l hXLs)
            cases hXInR with
            | head => exact absurd rfl hXNe
            | tail _ hInRs => exact hInRs
          · intro hXRs
            have hXNe : x ≠ l := Nat.ne_of_gt (strictlyIncreasing_lt_of_mem hRightInc x hXRs)
            have hXInL := (hSameMem x).mpr (List.mem_cons_of_mem l hXRs)
            cases hXInL with
            | head => exact absurd rfl hXNe
            | tail _ hInLs => exact hInLs

private theorem strictlyIncreasing_filter_range (n : Nat) (pred : Nat → Bool) :
    StrictlyIncreasing ((List.range n).filter pred) := by
  suffices ∀ (start len : Nat),
      StrictlyIncreasing ((List.range' start len).filter pred) by
    simpa [List.range_eq_range'] using this 0 n
  intro start len
  induction len generalizing start with
  | zero => simp [StrictlyIncreasing]
  | succ k ih =>
      simp only [List.range'_succ, List.filter_cons]
      cases pred start with
      | false =>
          simp only [Bool.false_eq_true, ↓reduceIte]
          exact ih (start + 1)
      | true =>
          simp only [↓reduceIte]
          have hTail := ih (start + 1)
          cases hF : (List.range' (start + 1) k).filter pred with
          | nil => trivial
          | cons nextVal restVals =>
              have hMem : nextVal ∈ (List.range' (start + 1) k).filter pred := by
                rw [hF]; exact List.mem_cons_self
              have hInRange := (List.mem_filter.mp hMem).1
              have hGe : start + 1 ≤ nextVal := by
                obtain ⟨stepIndex, _, hNextEq⟩ := List.mem_range'.mp hInRange
                omega
              rw [hF] at hTail
              exact ⟨by omega, hTail⟩

private theorem firstMatchingRow_some_of_mem_matching
    (armHeads : List DecisionHead)
    (armBodyMatches : Nat → Bool)
    (scrutineeHead : DecisionHead)
    (rows : List Nat)
    (rowIdx : Nat)
    (armHead : DecisionHead)
    (hMem : rowIdx ∈ rows)
    (hHead : armHeads[rowIdx]? = some armHead)
    (hHeadMatch : headMatchesArm scrutineeHead armHead = true)
    (hBodyMatch : armBodyMatches rowIdx = true) :
    ∃ foundRow, firstMatchingRow armHeads armBodyMatches scrutineeHead rows = some foundRow := by
  induction rows with
  | nil => cases hMem
  | cons currRow restRows ih =>
      simp only [firstMatchingRow]
      cases hCurr : armHeads[currRow]? with
      | none =>
          cases hMem with
          | head => rw [hHead] at hCurr; cases hCurr
          | tail _ hInRest => exact ih hInRest
      | some currHead =>
          by_cases hHit : headMatchesArm scrutineeHead currHead && armBodyMatches currRow
          · exact ⟨currRow, by simp [hHit]⟩
          · simp only [hHit, Bool.false_eq_true, ↓reduceIte]
            cases hMem with
            | head =>
                rw [hHead] at hCurr
                have hEq := Option.some.inj hCurr
                subst hEq
                simp [hHeadMatch, hBodyMatch] at hHit
            | tail _ hInRest => exact ih hInRest

/-- **Headline First-Match-Wins Theorem:**
    For every valid decision-tree grouping plan (`ValidGroupPlan`), every
    concrete scrutinee head `scrutineeHead ≠ Any`, and every totality-respecting
    guard/sub-pattern matcher `armBodyMatches`, evaluating the grouped decision
    tree yields the **exact same first matching arm** as linear top-to-bottom
    match evaluation. -/
theorem valid_group_plan_preserves_first_match_wins
    (armHeads : List DecisionHead)
    (armTotals : List Bool)
    (groups : List DecisionGroup)
    (hasDefault : Bool)
    (armBodyMatches : Nat → Bool)
    (scrutineeHead : DecisionHead)
    (hPlan : ValidGroupPlan armHeads armTotals groups hasDefault)
    (hTotality : TotalityRespected armTotals armBodyMatches)
    (_hScrutineeConcrete : scrutineeHead ≠ DecisionHead.Any) :
    evalGroupedMatch armHeads armBodyMatches groups hasDefault scrutineeHead =
      evalLinearMatch armHeads armBodyMatches scrutineeHead := by
  let testedCount := if hasDefault then armHeads.length - 1 else armHeads.length
  have hRangeSplit :
      List.range armHeads.length =
        if hasDefault then List.range (armHeads.length - 1) ++ [armHeads.length - 1]
        else List.range armHeads.length := by
    split
    · have hPos : armHeads.length = (armHeads.length - 1) + 1 := by
        have := hPlan.atLeastTwoArms; omega
      conv_lhs => rw [hPos, List.range_succ]
    · rfl
  unfold evalGroupedMatch evalLinearMatch
  cases hFind : groups.find? (fun group => decide (group.head = scrutineeHead)) with
  | some matchedGroup =>
      have hGroupMem : matchedGroup ∈ groups := List.mem_of_find?_eq_some hFind
      have hGroupHeadEq : matchedGroup.head = scrutineeHead := by
        have hPred := List.find?_some (p := fun group : DecisionGroup => decide (group.head = scrutineeHead)) hFind
        exact of_decide_eq_true hPred
      have hGroupValid : ValidGroup armHeads armTotals testedCount matchedGroup :=
        hPlan.everyGroupValid matchedGroup hGroupMem
      have hRowsEqFilter :
          (matchedGroup.rows.val.map fun rowIdx => rowIdx.val) =
            (List.range testedCount).filter (fun rowIdx =>
              match armHeads[rowIdx]? with
              | some armHead => headMatchesArm scrutineeHead armHead
              | none => false) := by
        apply sorted_unique_lists_equal
        · exact hGroupValid.rowsStrictlyIncreasing
        · exact strictlyIncreasing_filter_range testedCount _
        · intro rowIndex
          constructor
          · intro hInGroup
            obtain ⟨rowUsize, hRowMem, hRowVal⟩ := List.mem_map.mp hInGroup
            obtain ⟨hRowLt, hRowHead⟩ := hGroupValid.rowsInBoundsAndMatchingHead rowUsize hRowMem
            rw [← hRowVal]
            refine List.mem_filter.mpr ⟨List.mem_range.mpr hRowLt, ?_⟩
            rw [hRowHead]
            dsimp only
            rw [headMatchesArm_concrete scrutineeHead matchedGroup.head
              hGroupValid.headIsConcrete]
            simp [hGroupHeadEq]
          · intro hInFilter
            obtain ⟨hInRange, hMatches⟩ := List.mem_filter.mp hInFilter
            have hRowLt : rowIndex < testedCount := List.mem_range.mp hInRange
            obtain ⟨otherGroup, hOtherMem, rowUsize, hRowInOther, hRowVal⟩ :=
              hPlan.everyTestedRowCovered rowIndex hRowLt
            have hOtherValid := hPlan.everyGroupValid otherGroup hOtherMem
            obtain ⟨_, hRowHead⟩ := hOtherValid.rowsInBoundsAndMatchingHead rowUsize hRowInOther
            rw [hRowVal] at hRowHead
            rw [hRowHead] at hMatches
            dsimp only at hMatches
            rw [headMatchesArm_concrete scrutineeHead otherGroup.head
              hOtherValid.headIsConcrete] at hMatches
            have hOtherHeadEq : otherGroup.head = scrutineeHead := of_decide_eq_true hMatches
            have hSameGroup : otherGroup = matchedGroup := by
              have hNodup := hPlan.distinctGroupHeads
              obtain ⟨idxOther, hIdxOtherLt, hAtOther⟩ := List.mem_iff_getElem.mp hOtherMem
              obtain ⟨idxMatched, hIdxMatchedLt, hAtMatched⟩ := List.mem_iff_getElem.mp hGroupMem
              have hIdxEq : idxOther = idxMatched := by
                have hMapEq : (groups.map fun g => g.head)[idxOther]'(by simp [hIdxOtherLt]) =
                    (groups.map fun g => g.head)[idxMatched]'(by simp [hIdxMatchedLt]) := by
                  simp [hAtOther, hAtMatched, hOtherHeadEq, hGroupHeadEq]
                exact (List.Nodup.getElem_inj_iff hNodup).mp hMapEq
              subst hIdxEq
              rw [← hAtOther, hAtMatched]
            subst hSameGroup
            exact List.mem_map.mpr ⟨rowUsize, hRowInOther, hRowVal⟩
      obtain ⟨lastRow, hLastSome, hLastTotal⟩ := hGroupValid.lastRowIsTotal
      have hLastMem : lastRow ∈ matchedGroup.rows.val := List.mem_of_getLast? hLastSome
      obtain ⟨_, hLastHead⟩ := hGroupValid.rowsInBoundsAndMatchingHead lastRow hLastMem
      have hLastBody : armBodyMatches lastRow.val = true := hTotality lastRow.val hLastTotal
      have hLastHeadMatch : headMatchesArm scrutineeHead matchedGroup.head = true := by
        rw [headMatchesArm_concrete scrutineeHead matchedGroup.head hGroupValid.headIsConcrete]
        simp [hGroupHeadEq]
      obtain ⟨foundRow, hFound⟩ := firstMatchingRow_some_of_mem_matching
        armHeads armBodyMatches scrutineeHead
        (matchedGroup.rows.val.map fun r => r.val)
        lastRow.val matchedGroup.head
        (List.mem_map.mpr ⟨lastRow, hLastMem, rfl⟩)
        hLastHead hLastHeadMatch hLastBody
      have hTestedEval :
          firstMatchingRow armHeads armBodyMatches scrutineeHead (List.range testedCount) =
            some foundRow := by
        rw [← firstMatchingRow_filter_matching, ← hRowsEqFilter, hFound]
      dsimp only
      rw [hFound]
      rw [hRangeSplit]
      cases hDef : hasDefault with
      | false =>
          have hTestedEq : testedCount = armHeads.length := by simp [testedCount, hDef]
          rw [← hTestedEq]
          exact hTestedEval.symm
      | true =>
          have hTestedEq : testedCount = armHeads.length - 1 := by simp [testedCount, hDef]
          simp only [↓reduceIte, firstMatchingRow_append]
          rw [← hTestedEq, hTestedEval]
  | none =>
      have hNoTestedMatches :
          firstMatchingRow armHeads armBodyMatches scrutineeHead (List.range testedCount) = none := by
        rw [← firstMatchingRow_filter_matching]
        suffices hEmpty :
            (List.range testedCount).filter (fun rowIdx =>
              match armHeads[rowIdx]? with
              | some armHead => headMatchesArm scrutineeHead armHead
              | none => false) = [] by
          rw [hEmpty]; rfl
        rw [List.filter_eq_nil_iff]
        intro rowIndex hInRange
        have hRowLt : rowIndex < testedCount := List.mem_range.mp hInRange
        obtain ⟨someGroup, hGroupMem, rowUsize, hRowInGroup, hRowVal⟩ :=
          hPlan.everyTestedRowCovered rowIndex hRowLt
        have hGroupValid := hPlan.everyGroupValid someGroup hGroupMem
        obtain ⟨_, hRowHead⟩ := hGroupValid.rowsInBoundsAndMatchingHead rowUsize hRowInGroup
        rw [hRowVal] at hRowHead
        rw [hRowHead]
        dsimp only
        rw [headMatchesArm_concrete scrutineeHead someGroup.head hGroupValid.headIsConcrete]
        have hNotEq : someGroup.head ≠ scrutineeHead := by
          intro hEq
          have hFalse := List.find?_eq_none.mp hFind someGroup hGroupMem
          simp [hEq] at hFalse
        simp [hNotEq]
      rw [hRangeSplit]
      cases hDef : hasDefault with
      | false =>
          have hTestedEq : testedCount = armHeads.length := by simp [testedCount, hDef]
          simp only [Bool.false_eq_true, ↓reduceIte]
          rw [← hTestedEq, hNoTestedMatches]
      | true =>
          have hTestedEq : testedCount = armHeads.length - 1 := by simp [testedCount, hDef]
          simp only [↓reduceIte, firstMatchingRow_append]
          rw [← hTestedEq, hNoTestedMatches]

/-! ## Section 3: Soundness of `verify_group_plan`, `find_group`, `all_groups_total`, and `plan_groups` -/

private theorem decisionHead_eq_spec (a b : DecisionHead) :
    DecisionHead.Insts.CoreCmpPartialEqDecisionHead.eq a b = ok (decide (a = b)) := by
  unfold DecisionHead.Insts.CoreCmpPartialEqDecisionHead.eq
  cases a <;> cases b <;>
    simp [DecisionHead.read_discriminant,
      core.U32.Insts.CoreCmpPartialEqU32, core.U64.Insts.CoreCmpPartialEqU64,
      core.Bool.Insts.CoreCmpPartialEqBool]
  · rename_i x y; by_cases h : x = y <;> simp [h]
  · rename_i a1 a2 a3 b1 b2 b3
    by_cases h1 : a1 = b1 <;> by_cases h2 : a2 = b2 <;> cases a3 <;> cases b3 <;> simp [h1, h2]
  · rename_i x y; by_cases h : x = y <;> simp [h]
  · rename_i x y; cases x <;> cases y <;> rfl
  · rename_i x y; by_cases h : x = y <;> simp [h]

private theorem option_bool_eq_spec (a b : core.option.Option Bool) :
    core.option.Option.Insts.CoreCmpPartialEqOption.eq
      core.Bool.Insts.CoreCmpPartialEqBool a b = ok (decide (a = b)) := by
  cases a <;> cases b <;>
    simp [core.option.Option.Insts.CoreCmpPartialEqOption.eq,
      core.Bool.Insts.CoreCmpPartialEqBool]
  · rename_i x y
    cases x <;> cases y <;> rfl

private theorem slice_last_spec {α : Type _} (s : Slice α) :
    core.slice.Slice.last s = ok s.val.getLast? := by
  unfold core.slice.Slice.last core.slice.Slice.is_empty core.slice.Slice.len
    rust_primitives.slice.slice_length
  simp only [bind_ok]
  cases hList : s.val with
  | nil =>
    have hLen0 : Slice.len s = 0#usize := UScalar.eq_of_val_eq (by simp [Slice.len, hList])
    simp [hLen0]
  | cons hd tl =>
    have hLenPos : 0 < s.val.length := by simp [hList]
    have hLenNe0 : Slice.len s ≠ 0#usize := by
      intro hZ
      have := congrArg UScalar.val hZ
      simp [Slice.len, hList] at this
    simp only [hLenNe0]
    set lastIdx : Std.Usize := UScalar.mk (ty := .Usize) (BitVec.ofNat UScalarTy.Usize.numBits (s.val.length - 1))
    have hSub : (Slice.len s - 1#usize) = ok lastIdx := by
      change UScalar.sub (Slice.len s) 1#usize = ok lastIdx
      unfold UScalar.sub
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      have hLenVal : (Slice.len s).val = s.val.length := by simp [Slice.len]
      split
      · omega
      · apply congrArg ok
        apply UScalar.eq_of_val_eq
        rw [hLenVal, h1]
    rw [hSub, bind_ok]
    have hLastVal : lastIdx.val = s.val.length - 1 := by
      have hBound : s.val.length < 2 ^ UScalarTy.Usize.numBits := by
        simpa [Slice.len] using (Slice.len s).hBounds
      change (BitVec.ofNat UScalarTy.Usize.numBits (s.val.length - 1)).toNat = s.val.length - 1
      rw [BitVec.toNat_ofNat, Nat.mod_eq_of_lt (by omega)]
    have hGet : s[lastIdx]? = some (s.val[s.val.length - 1]'(by omega)) := by
      change s.val[lastIdx.val]? = some (s.val[s.val.length - 1]'(by omega))
      rw [hLastVal, List.getElem?_eq_getElem (by omega)]
    unfold rust_primitives.slice.slice_index Slice.index_usize
    rw [hGet, bind_ok]
    have hGetLast : s.val.getLast? = some (s.val[s.val.length - 1]'(by omega)) := by
      rw [List.getLast?_eq_getElem?]
      simp [hList]
    simp [← hList, hGetLast]

private theorem vec_is_empty_spec {α : Type _} (v : alloc.vec.Vec α) :
    alloc.vec.Vec.is_empty v = ok (decide (v.val = [])) := by
  unfold alloc.vec.Vec.is_empty rust_primitives.sequence.seq_len
  simp only [bind_ok]
  apply congrArg ok
  cases hV : v.val with
  | nil =>
    have hZ : Slice.len v = 0#usize := UScalar.eq_of_val_eq (by simp [Slice.len, hV])
    simp [hZ]
  | cons _ _ =>
    have hNe : Slice.len v ≠ 0#usize := by
      intro hZ
      have := congrArg UScalar.val hZ
      simp [Slice.len, hV] at this
    simp [hNe]

private theorem group_last_is_total_sound
    (rows : Slice Std.Usize) (totals : Slice Bool)
    (hOk : group_last_is_total rows totals = ok true) :
    ∃ lastRow : Std.Usize,
      rows.val.getLast? = some lastRow ∧
      totals.val[lastRow.val]? = some true := by
  unfold group_last_is_total at hOk
  rw [slice_last_spec, bind_ok] at hOk
  cases hLast : rows.val.getLast? with
  | none =>
    simp [hLast] at hOk
  | some lastRow =>
    simp only [hLast] at hOk
    obtain ⟨maybeTot, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hOk
    have hGetSpec := (slice_get_usize_spec totals lastRow).ofOk maybeTot hGetOk
    cases maybeTot with
    | none => exact Bool.noConfusion (ok_value_inj hAfterGet)
    | some isTot =>
      have hTrue : isTot = true := ok_value_inj hAfterGet
      subst hTrue
      exact ⟨lastRow, rfl, hGetSpec⟩

private theorem row_matches_head_sound
    (heads : Slice DecisionHead) (row : Std.Usize) (expectedHead : DecisionHead)
    (hOk : row_matches_head heads row expectedHead = ok true) :
    heads.val[row.val]? = some expectedHead := by
  unfold row_matches_head at hOk
  obtain ⟨maybeHead, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hOk
  have hGetSpec := (slice_get_usize_spec heads row).ofOk maybeHead hGetOk
  cases maybeHead with
  | none => exact Bool.noConfusion (ok_value_inj hAfterGet)
  | some actualHead =>
    dsimp only at hAfterGet
    rw [decisionHead_eq_spec] at hAfterGet
    have hEq := of_decide_eq_true (ok_value_inj hAfterGet)
    subst hEq
    exact hGetSpec

private theorem has_duplicate_head_false_sound
    (groups : Slice DecisionGroup) (target : DecisionHead) :
    ∀ (rem : Nat) (index : Std.Usize),
      groups.val.length - index.val = rem →
      has_duplicate_head groups target index = ok false →
      ∀ pos (hPos : pos < groups.val.length), index.val ≤ pos →
        (groups.val[pos]'hPos).head ≠ target := by
  intro rem
  induction rem with
  | zero =>
    intro index hRem _ pos hPos hGe
    omega
  | succ prevRem ih =>
    intro index hRem hCall pos hPos hGe
    have hIdxLt : index.val < groups.val.length := by omega
    rw [has_duplicate_head] at hCall
    obtain ⟨maybeG, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec groups index).ofOk maybeG hGetOk
    cases maybeG with
    | none =>
      rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
      cases hGetSpec
    | some g =>
      dsimp only at hAfterGet
      rw [decisionHead_eq_spec, bind_ok, saturating_add_usize_eq, bind_ok] at hAfterGet
      obtain ⟨restDup, hRestOk, hAfterRest⟩ := rustm_bind_eq_ok hAfterGet
      have hOrFalse : (decide (g.head = target) || restDup) = false := ok_value_inj hAfterRest
      rw [Bool.or_eq_false_iff] at hOrFalse
      have hNe : g.head ≠ target := of_decide_eq_false hOrFalse.1
      have hRestFalse : restDup = false := hOrFalse.2
      subst hRestFalse
      by_cases hEqPos : pos = index.val
      · subst hEqPos
        rw [List.getElem?_eq_getElem hPos] at hGetSpec
        have hGEq := Option.some.inj hGetSpec
        rw [hGEq]; exact hNe
      · have hIdxLtMax : index.val < Usize.max := by
          have := groups.property; omega
        have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
          saturating_add_one_val index hIdxLtMax
        exact ih (UScalar.saturating_add index 1#usize) (by omega) hRestOk pos hPos (by omega)

private theorem strictlyIncreasing_cons_of_lt
    {x : Nat} {xs : List Nat}
    (hInc : StrictlyIncreasing xs)
    (hLt : ∀ y ∈ xs, x < y) :
    StrictlyIncreasing (x :: xs) := by
  cases xs with
  | nil => trivial
  | cons y ys =>
    exact ⟨hLt y List.mem_cons_self, hInc⟩

private theorem verify_group_rows_sound
    (heads : Slice DecisionHead) (expectedHead : DecisionHead)
    (rows : Slice Std.Usize) (tested : Std.Usize) :
    ∀ (rem : Nat) (index : Std.Usize) (prev : core.option.Option Std.Usize),
      rows.val.length - index.val = rem →
      verify_group_rows heads expectedHead rows tested index prev = ok true →
      StrictlyIncreasing ((rows.val.drop index.val).map fun r => r.val) ∧
      (∀ p, prev = some p → ∀ r ∈ rows.val.drop index.val, p.val < r.val) ∧
      (∀ r ∈ rows.val.drop index.val, r.val < tested.val ∧ heads.val[r.val]? = some expectedHead) := by
  intro rem
  induction rem with
  | zero =>
    intro index prev hRem _
    have hDropNil : rows.val.drop index.val = [] := List.drop_eq_nil_of_le (by omega)
    simp [hDropNil, StrictlyIncreasing]
  | succ prevRem ih =>
    intro index prev hRem hCall
    have hIdxLt : index.val < rows.val.length := by omega
    rw [verify_group_rows] at hCall
    obtain ⟨maybeRow, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec rows index).ofOk maybeRow hGetOk
    cases maybeRow with
    | none =>
      rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
      cases hGetSpec
    | some row =>
      obtain ⟨orderOk, hOrderEq, hAfterOrder⟩ := rustm_bind_eq_ok hAfterGet
      obtain ⟨headOk, hHeadEq, hAfterHead⟩ := rustm_bind_eq_ok hAfterOrder
      rw [saturating_add_usize_eq, bind_ok] at hAfterHead
      obtain ⟨restOk, hRestEq, hAfterRest⟩ := rustm_bind_eq_ok hAfterHead
      have hAllTrue := ok_value_inj hAfterRest
      simp only [Bool.and_eq_true] at hAllTrue
      rcases hAllTrue with ⟨⟨⟨hLtDec, hOrderTrue⟩, hHeadTrue⟩, hRestTrue⟩
      subst hOrderTrue; subst hHeadTrue; subst hRestTrue
      have hRowLt : row.val < tested.val := by
        have hLt := of_decide_eq_true hLtDec
        change row.bv < tested.bv at hLt
        rwa [BitVec.lt_def] at hLt
      have hRowHead : heads.val[row.val]? = some expectedHead :=
        row_matches_head_sound heads row expectedHead hHeadEq
      have hIdxLtMax : index.val < Usize.max := by
        have := rows.property; omega
      have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
        saturating_add_one_val index hIdxLtMax
      have ⟨hTailInc, hTailGtRow, hTailProps⟩ :=
        ih (UScalar.saturating_add index 1#usize) (some row) (by omega) hRestEq
      have hRowAt : rows.val[index.val]'hIdxLt = row := by
        rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
        exact Option.some.inj hGetSpec
      have hDropEq : rows.val.drop index.val = row :: rows.val.drop (index.val + 1) := by
        rw [← hRowAt, List.drop_eq_getElem_cons hIdxLt]
      have hDropNext : rows.val.drop (UScalar.saturating_add index 1#usize).val =
          rows.val.drop (index.val + 1) := by
        rw [hNextVal]
      rw [hDropNext] at hTailInc hTailGtRow hTailProps
      have hPrevLtRow : ∀ p, prev = some p → p.val < row.val := by
        intro p hP
        subst hP
        have hGt := of_decide_eq_true (ok_value_inj hOrderEq)
        change p.bv < row.bv at hGt
        rwa [BitVec.lt_def] at hGt
      rw [hDropEq]
      refine ⟨?_, ?_, ?_⟩
      · simp only [List.map_cons]
        apply strictlyIncreasing_cons_of_lt hTailInc
        intro y hY
        obtain ⟨r, hRMem, rfl⟩ := List.mem_map.mp hY
        exact hTailGtRow row rfl r hRMem
      · intro p hP r hRMem
        cases hRMem with
        | head => exact hPrevLtRow p hP
        | tail _ hInTail => exact Nat.lt_trans (hPrevLtRow p hP) (hTailGtRow row rfl r hInTail)
      · intro r hRMem
        cases hRMem with
        | head => exact ⟨hRowLt, hRowHead⟩
        | tail _ hInTail => exact hTailProps r hInTail

private theorem nodup_length_le_of_subset {α : Type _} [DecidableEq α] :
    ∀ (xs ys : List α), xs.Nodup → (∀ a ∈ xs, a ∈ ys) → xs.length ≤ ys.length := by
  intro xs
  induction xs with
  | nil => intro ys _ _; exact Nat.zero_le _
  | cons x rest ih =>
    intro ys hNodup hSub
    rw [List.nodup_cons] at hNodup
    have hXIn : x ∈ ys := hSub x List.mem_cons_self
    have hRestSub : ∀ a ∈ rest, a ∈ ys.erase x := by
      intro a hA
      have hNe : a ≠ x := fun hEq => hNodup.1 (hEq ▸ hA)
      exact (List.mem_erase_of_ne hNe).mpr (hSub a (List.mem_cons_of_mem x hA))
    have hLe := ih (ys.erase x) hNodup.2 hRestSub
    have hEraseLen : (ys.erase x).length + 1 = ys.length := by
      rw [List.length_erase_of_mem hXIn]
      have hPos : 0 < ys.length := List.length_pos_of_mem hXIn
      omega
    simp only [List.length_cons]
    omega

private theorem strictlyIncreasing_nodup :
    ∀ (xs : List Nat), StrictlyIncreasing xs → xs.Nodup := by
  intro xs
  induction xs with
  | nil => intro _; exact List.nodup_nil
  | cons x rest ih =>
    intro hInc
    rw [List.nodup_cons]
    refine ⟨fun hMem => ?_, ih ?_⟩
    · have hLt := strictlyIncreasing_lt_of_mem hInc x hMem
      omega
    · cases rest with
      | nil => trivial
      | cons _ _ => exact hInc.2

private theorem flatMap_nodup_of_disjoint
    (armHeads : List DecisionHead) (tested : Nat) :
    ∀ (gs : List DecisionGroup),
      (gs.map fun g => g.head).Nodup →
      (∀ g ∈ gs, StrictlyIncreasing (g.rows.val.map fun r => r.val) ∧
        ∀ r ∈ g.rows.val, r.val < tested ∧ armHeads[r.val]? = some g.head) →
      (gs.flatMap fun g => g.rows.val.map fun r => r.val).Nodup := by
  intro gs
  induction gs with
  | nil => intro _ _; exact List.nodup_nil
  | cons g rest ih =>
    intro hHeadsNodup hValid
    rw [List.map_cons, List.nodup_cons] at hHeadsNodup
    have hGValid := hValid g List.mem_cons_self
    have hRestValid : ∀ g' ∈ rest, StrictlyIncreasing (g'.rows.val.map fun r => r.val) ∧
        ∀ r ∈ g'.rows.val, r.val < tested ∧ armHeads[r.val]? = some g'.head :=
      fun g' hMem => hValid g' (List.mem_cons_of_mem g hMem)
    simp only [List.flatMap_cons]
    rw [List.nodup_append]
    refine ⟨strictlyIncreasing_nodup _ hGValid.1, ih hHeadsNodup.2 hRestValid, ?_⟩
    intro x hXInG y hYInRest hEq
    subst hEq
    obtain ⟨r1, hR1Mem, rfl⟩ := List.mem_map.mp hXInG
    obtain ⟨g', hG'Mem, hInG'⟩ := List.mem_flatMap.mp hYInRest
    obtain ⟨r2, hR2Mem, hR2Val⟩ := List.mem_map.mp hInG'
    have hHead1 := (hGValid.2 r1 hR1Mem).2
    have hHead2 := ((hRestValid g' hG'Mem).2 r2 hR2Mem).2
    rw [hR2Val] at hHead2
    rw [hHead1] at hHead2
    have hEqHead : g.head = g'.head := Option.some.inj hHead2
    exact hHeadsNodup.1 (List.mem_map.mpr ⟨g', hG'Mem, hEqHead.symm⟩)

private theorem verify_groups_from_sound
    (heads : Slice DecisionHead) (totals : Slice Bool)
    (groups : Slice DecisionGroup) (tested : Std.Usize) :
    ∀ (rem : Nat) (index seenCount : Std.Usize),
      groups.val.length - index.val = rem →
      verify_groups_from heads totals groups tested index seenCount = ok true →
      (∀ g ∈ groups.val.drop index.val,
        ValidGroup heads.val totals.val tested.val g) ∧
      ((groups.val.drop index.val).map fun g => g.head).Nodup ∧
      (∀ (hNoSat : seenCount.val + ((groups.val.drop index.val).flatMap fun g => g.rows.val.map fun r => r.val).length ≤ Usize.max),
        seenCount.val + ((groups.val.drop index.val).flatMap fun g => g.rows.val.map fun r => r.val).length = tested.val) := by
  intro rem
  induction rem with
  | zero =>
    intro index seenCount hRem hCall
    have hDropNil : groups.val.drop index.val = [] := List.drop_eq_nil_of_le (by omega)
    rw [verify_groups_from] at hCall
    obtain ⟨maybeG, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec groups index).ofOk maybeG hGetOk
    cases maybeG with
    | some _ =>
      rw [List.getElem?_eq_none (by omega)] at hGetSpec
      cases hGetSpec
    | none =>
      have hEq : seenCount = tested := of_decide_eq_true (ok_value_inj hAfterGet)
      simp only [hDropNil, List.not_mem_nil, false_implies, implies_true, List.map_nil,
        List.nodup_nil, List.flatMap_nil, List.length_nil, Nat.add_zero, true_and]
      intro _
      exact congrArg UScalar.val hEq
  | succ prevRem ih =>
    intro index seenCount hRem hCall
    have hIdxLt : index.val < groups.val.length := by omega
    rw [verify_groups_from] at hCall
    obtain ⟨maybeG, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec groups index).ofOk maybeG hGetOk
    cases maybeG with
    | none =>
      rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
      cases hGetSpec
    | some g =>
      dsimp only at hAfterGet
      rw [vec_deref_eq, bind_ok] at hAfterGet
      obtain ⟨lastTot, hLastEq, hAfterLast⟩ := rustm_bind_eq_ok hAfterGet
      rw [decisionHead_is_any_spec, bind_ok, vec_is_empty_spec, bind_ok,
        saturating_add_usize_eq, bind_ok] at hAfterLast
      obtain ⟨hasDup, hDupEq, hAfterDup⟩ := rustm_bind_eq_ok hAfterLast
      obtain ⟨rowsOk, hRowsEq, hAfterRows⟩ := rustm_bind_eq_ok hAfterDup
      unfold alloc.vec.Vec.len rust_primitives.sequence.seq_len at hAfterRows
      simp only [bind_ok] at hAfterRows
      rw [saturating_add_usize_eq, bind_ok] at hAfterRows
      obtain ⟨restOk, hRestEq, hAfterRest⟩ := rustm_bind_eq_ok hAfterRows
      have hAllTrue := ok_value_inj hAfterRest
      simp only [Bool.and_eq_true, decide_eq_true_eq] at hAllTrue
      rcases hAllTrue with ⟨⟨⟨⟨⟨hNotAnyDec, hNotEmpDec⟩, hDupFalse⟩, hRowsTrue⟩, hLastTrue⟩, hRestTrue⟩
      have hDupEqFalse : hasDup = false := by cases hasDup <;> simp_all
      subst hDupEqFalse; subst hRowsTrue; subst hLastTrue; subst hRestTrue
      have hNotAny : g.head ≠ DecisionHead.Any := by
        intro hEq; rw [hEq] at hNotAnyDec; simp at hNotAnyDec
      have hNotEmpty : g.rows.val ≠ [] := by
        intro hEq; rw [hEq] at hNotEmpDec; simp at hNotEmpDec
      have ⟨hLastRow, hLastSome, hLastTotal⟩ := group_last_is_total_sound (vecAsSlice g.rows) totals hLastEq
      have ⟨hRowsInc, _, hRowsProps⟩ :=
        verify_group_rows_sound heads g.head (vecAsSlice g.rows) tested g.rows.val.length 0#usize none
          (by simp [vecAsSlice_val]) hRowsEq
      have hGValid : ValidGroup heads.val totals.val tested.val g := {
        headIsConcrete := hNotAny
        rowsNonEmpty := hNotEmpty
        rowsStrictlyIncreasing := by simpa [vecAsSlice_val] using hRowsInc
        rowsInBoundsAndMatchingHead := by simpa [vecAsSlice_val] using hRowsProps
        lastRowIsTotal := ⟨hLastRow, by simpa [vecAsSlice_val] using hLastSome, hLastTotal⟩
      }
      have hIdxLtMax : index.val < Usize.max := by
        have := groups.property; omega
      have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
        saturating_add_one_val index hIdxLtMax
      have hNoDupAfter :=
        has_duplicate_head_false_sound groups g.head (groups.val.length - (UScalar.saturating_add index 1#usize).val)
          (UScalar.saturating_add index 1#usize) rfl hDupEq
      have ⟨hTailValid, hTailNodup, hTailCount⟩ :=
        ih (UScalar.saturating_add index 1#usize) (UScalar.saturating_add seenCount (Slice.len g.rows))
          (by omega) hRestEq
      have hGAt : groups.val[index.val]'hIdxLt = g := by
        rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
        exact Option.some.inj hGetSpec
      have hDropEq : groups.val.drop index.val = g :: groups.val.drop (index.val + 1) := by
        rw [← hGAt, List.drop_eq_getElem_cons hIdxLt]
      have hDropNext : groups.val.drop (UScalar.saturating_add index 1#usize).val =
          groups.val.drop (index.val + 1) := by
        rw [hNextVal]
      rw [hDropNext] at hTailValid hTailNodup hTailCount
      rw [hDropEq]
      refine ⟨?_, ?_, ?_⟩
      · intro g' hMem
        cases hMem with
        | head => exact hGValid
        | tail _ hInTail => exact hTailValid g' hInTail
      · simp only [List.map_cons, List.nodup_cons]
        refine ⟨?_, hTailNodup⟩
        intro hHeadInTail
        obtain ⟨g', hG'Mem, hHeadEq⟩ := List.mem_map.mp hHeadInTail
        obtain ⟨k, hKLt, hAtK⟩ := List.mem_iff_getElem.mp hG'Mem
        have hPosLt : index.val + 1 + k < groups.val.length := by
          simp at hKLt; omega
        have hAtOrig : groups.val[index.val + 1 + k]'hPosLt = g' := by
          simpa [List.getElem_drop] using hAtK
        have hNe := hNoDupAfter (index.val + 1 + k) hPosLt (by omega)
        rw [hAtOrig] at hNe
        exact hNe hHeadEq
      · intro hNoSat
        simp only [List.flatMap_cons, List.length_append, List.length_map] at hNoSat ⊢
        have hSatVal : (UScalar.saturating_add seenCount (Slice.len g.rows)).val =
            seenCount.val + g.rows.val.length := by
          have hLenG : (Slice.len g.rows).val = g.rows.val.length := by simp [Slice.len]
          have hMaxPow : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
            rcases System.Platform.numBits_eq with hBits | hBits <;>
              simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]
          unfold UScalar.saturating_add
          change (BitVec.ofNat UScalarTy.Usize.numBits
            (min (UScalar.max UScalarTy.Usize) (seenCount.val + (Slice.len g.rows).val))).toNat =
            seenCount.val + g.rows.val.length
          rw [BitVec.toNat_ofNat, hLenG]
          have hMaxEq : UScalar.max UScalarTy.Usize = Usize.max := by
            rcases System.Platform.numBits_eq with hBits | hBits <;>
              simp [UScalar.max, Usize.max, UScalarTy.numBits, Usize.numBits, hBits]
          rw [hMaxEq, Nat.min_eq_right (by omega), Nat.mod_eq_of_lt (by omega)]
        have hRes := hTailCount (by omega)
        omega

/-- **Verifier Soundness Theorem (`verify_group_plan`)**: Whenever Hax-extracted
    `decision.verify_group_plan` returns `ok true`, the candidate plan satisfies
    `ValidGroupPlan`, and hence by `valid_group_plan_preserves_first_match_wins`
    preserves exact first-match-wins semantics. -/
theorem verify_group_plan_sound
    (heads : Slice DecisionHead) (totals : Slice Bool)
    (groups : Slice DecisionGroup) (hasDefault : Bool)
    (hVerified : verify_group_plan heads totals groups hasDefault = ok true) :
    ValidGroupPlan heads.val totals.val groups.val hasDefault := by
  unfold verify_group_plan at hVerified
  obtain ⟨tested, hTestedEq, hAfterTested⟩ := rustm_bind_eq_ok hVerified
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hAfterTested
  simp only [bind_ok] at hAfterTested
  obtain ⟨maybeDef, hValHeadsEq, hAfterValHeads⟩ := rustm_bind_eq_ok hAfterTested
  rw [option_bool_eq_spec, bind_ok] at hAfterValHeads
  obtain ⟨groupsOk, hGroupsEq, hAfterGroups⟩ := rustm_bind_eq_ok hAfterValHeads
  have hAllTrue := ok_value_inj hAfterGroups
  simp only [Bool.and_eq_true] at hAllTrue
  rcases hAllTrue with ⟨⟨⟨hSameLenDec, hDefDec⟩, hGe2Dec⟩, hGroupsTrue⟩
  subst hGroupsTrue
  have hSameLen : heads.val.length = totals.val.length := by
    have hEq := of_decide_eq_true hSameLenDec
    have := congrArg UScalar.val hEq
    simpa [Slice.len] using this
  have hMaybeDefEq : maybeDef = core.option.Option.Some hasDefault := of_decide_eq_true hDefDec
  subst hMaybeDefEq
  have ⟨hAtLeastTwo, hNoEarlyAny, hLastDefault⟩ :=
    validate_heads_sound heads hasDefault hValHeadsEq
  have hAtLeastTwoGroups : 2 ≤ groups.val.length := by
    have hGe := of_decide_eq_true hGe2Dec
    change (2#usize : Std.Usize).bv ≤ (Slice.len groups).bv at hGe
    rw [BitVec.le_def] at hGe
    have h2 : (2#usize : Std.Usize).val = 2 := by decide
    have hGLen : (Slice.len groups).val = groups.val.length := by simp [Slice.len]
    change (2#usize : Std.Usize).val ≤ (Slice.len groups).val at hGe
    omega
  have hTestedVal : tested.val = if hasDefault then heads.val.length - 1 else heads.val.length := by
    cases hasDefault with
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte, core.slice.Slice.len,
        rust_primitives.slice.slice_length] at hTestedEq ⊢
      have hEq := ok_value_inj hTestedEq
      rw [← hEq]; simp [Slice.len]
    | true =>
      simp only [↓reduceIte, core.slice.Slice.len,
        rust_primitives.slice.slice_length, bind_ok] at hTestedEq ⊢
      unfold core.num.Usize.saturating_sub rust_primitives.arithmetic.saturating_sub_usize at hTestedEq
      have hEq := ok_value_inj hTestedEq
      rw [← hEq]
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      have hHLen : (Slice.len heads).val = heads.val.length := by simp [Slice.len]
      have hBound := (Slice.len heads).hBounds
      change (BitVec.ofNat UScalarTy.Usize.numBits ((Slice.len heads).val - (1#usize).val)).toNat =
        heads.val.length - 1
      rw [BitVec.toNat_ofNat, hHLen, h1, Nat.mod_eq_of_lt (by omega)]
  have ⟨hEveryValid, hDistinctHeads, hCountEq⟩ :=
    verify_groups_from_sound heads totals groups tested groups.val.length 0#usize 0#usize
      (by simp) hGroupsEq
  simp only [show (0#usize : Std.Usize).val = 0 by decide, List.drop_zero, Nat.zero_add] at hEveryValid hDistinctHeads hCountEq
  let allRows : List Nat := groups.val.flatMap fun g => g.rows.val.map fun r => r.val
  have hAllRowsNodup : allRows.Nodup :=
    flatMap_nodup_of_disjoint heads.val tested.val groups.val hDistinctHeads
      (fun g hMem => ⟨(hEveryValid g hMem).rowsStrictlyIncreasing,
                      (hEveryValid g hMem).rowsInBoundsAndMatchingHead⟩)
  have hAllRowsSubRange : ∀ x ∈ allRows, x ∈ List.range tested.val := by
    intro x hX
    obtain ⟨g, hGMem, hInG⟩ := List.mem_flatMap.mp hX
    obtain ⟨r, hRMem, rfl⟩ := List.mem_map.mp hInG
    exact List.mem_range.mpr ((hEveryValid g hGMem).rowsInBoundsAndMatchingHead r hRMem).1
  have hAllRowsLeTested : allRows.length ≤ tested.val := by
    have hLe := nodup_length_le_of_subset allRows (List.range tested.val) hAllRowsNodup hAllRowsSubRange
    simpa [List.length_range] using hLe
  have hTestedLeHeads : tested.val ≤ heads.val.length := by
    cases hasDefault <;> simp only [↓reduceIte, Bool.false_eq_true] at hTestedVal <;> omega
  have hAllRowsLeMax : allRows.length ≤ Usize.max := by
    have hHMax := heads.property
    omega
  have hAllRowsEqTested : allRows.length = tested.val := hCountEq hAllRowsLeMax
  refine ⟨hSameLen, hAtLeastTwo, hNoEarlyAny, hLastDefault, hAtLeastTwoGroups,
    hDistinctHeads, by simpa [hTestedVal] using hEveryValid, ?_⟩
  dsimp only
  intro rowIndex hRowLt
  have hRowLtTested : rowIndex < tested.val := by simpa [hTestedVal] using hRowLt
  have hInAllRows : rowIndex ∈ allRows := by
    by_contra hNotIn
    have hConsNodup : (rowIndex :: allRows).Nodup := List.nodup_cons.mpr ⟨hNotIn, hAllRowsNodup⟩
    have hConsSub : ∀ x ∈ rowIndex :: allRows, x ∈ List.range tested.val := by
      intro x hX
      cases hX with
      | head => exact List.mem_range.mpr hRowLtTested
      | tail _ hIn => exact hAllRowsSubRange x hIn
    have hLe := nodup_length_le_of_subset (rowIndex :: allRows) (List.range tested.val) hConsNodup hConsSub
    simp only [List.length_cons, List.length_range] at hLe
    omega
  obtain ⟨g, hGMem, hInG⟩ := List.mem_flatMap.mp hInAllRows
  obtain ⟨r, hRMem, hRVal⟩ := List.mem_map.mp hInG
  exact ⟨g, hGMem, r, hRMem, hRVal⟩

private theorem find_group_from_sound
    (groups : Slice DecisionGroup) (target : DecisionHead) :
    ∀ (rem : Nat) (index : Std.Usize) (res : core.option.Option Std.Usize),
      groups.val.length - index.val = rem →
      find_group_from groups target index = ok res →
      match res with
      | core.option.Option.Some slot =>
        ∃ (hIn : slot.val < groups.val.length),
          index.val ≤ slot.val ∧ (groups.val[slot.val]'hIn).head = target
      | core.option.Option.None =>
        ∀ pos (hPos : pos < groups.val.length), index.val ≤ pos →
          (groups.val[pos]'hPos).head ≠ target := by
  intro rem
  induction rem with
  | zero =>
    intro index res hRem hCall
    rw [find_group_from] at hCall
    obtain ⟨maybeG, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec groups index).ofOk maybeG hGetOk
    cases maybeG with
    | some _ =>
      rw [List.getElem?_eq_none (by omega)] at hGetSpec
      cases hGetSpec
    | none =>
      have hResEq := ok_value_inj hAfterGet
      subst hResEq
      intro pos hPos hGe; omega
  | succ prevRem ih =>
    intro index res hRem hCall
    have hIdxLt : index.val < groups.val.length := by omega
    rw [find_group_from] at hCall
    obtain ⟨maybeG, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec groups index).ofOk maybeG hGetOk
    cases maybeG with
    | none =>
      rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
      cases hGetSpec
    | some g =>
      dsimp only at hAfterGet
      have hGAt : groups.val[index.val]'hIdxLt = g := by
        rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
        exact Option.some.inj hGetSpec
      rw [decisionHead_eq_spec, bind_ok] at hAfterGet
      by_cases hEqHead : g.head = target
      · simp only [hEqHead, decide_true, ↓reduceIte] at hAfterGet
        have hResEq := ok_value_inj hAfterGet
        subst hResEq
        exact ⟨hIdxLt, Nat.le_refl _, by rw [hGAt]; exact hEqHead⟩
      · simp only [hEqHead, decide_false, Bool.false_eq_true, ↓reduceIte] at hAfterGet
        rw [saturating_add_usize_eq, bind_ok] at hAfterGet
        have hIdxLtMax : index.val < Usize.max := by
          have := groups.property; omega
        have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
          saturating_add_one_val index hIdxLtMax
        have hTail := ih (UScalar.saturating_add index 1#usize) res (by omega) hAfterGet
        cases res with
        | some slot =>
          obtain ⟨hSlotIn, hGe, hHeadEq⟩ := hTail
          exact ⟨hSlotIn, by omega, hHeadEq⟩
        | none =>
          intro pos hPos hGe
          by_cases hPosEq : pos = index.val
          · subst hPosEq; rw [hGAt]; exact hEqHead
          · exact hTail pos hPos (by omega)

/-- Soundness of Hax-extracted `decision.find_group`. -/
theorem find_group_sound
    (groups : Slice DecisionGroup) (target : DecisionHead)
    (res : core.option.Option Std.Usize)
    (hCall : find_group groups target = ok res) :
    match res with
    | core.option.Option.Some slot =>
      ∃ (hIn : slot.val < groups.val.length), (groups.val[slot.val]'hIn).head = target
    | core.option.Option.None =>
      ∀ g ∈ groups.val, g.head ≠ target := by
  unfold find_group at hCall
  have hRes := find_group_from_sound groups target groups.val.length 0#usize res (by simp) hCall
  cases res with
  | some slot =>
    obtain ⟨hIn, _, hHead⟩ := hRes
    exact ⟨hIn, hHead⟩
  | none =>
    intro g hMem
    obtain ⟨pos, hPos, hAt⟩ := List.mem_iff_getElem.mp hMem
    rw [← hAt]
    exact hRes pos hPos (Nat.zero_le _)

private theorem all_groups_total_from_sound
    (groups : Slice DecisionGroup) (totals : Slice Bool) :
    ∀ (rem : Nat) (index : Std.Usize),
      groups.val.length - index.val = rem →
      all_groups_total_from groups totals index = ok true →
      ∀ g ∈ groups.val.drop index.val,
        ∃ lastRow : Std.Usize,
          g.rows.val.getLast? = some lastRow ∧
          totals.val[lastRow.val]? = some true := by
  intro rem
  induction rem with
  | zero =>
    intro index hRem _
    have hNil : groups.val.drop index.val = [] := List.drop_eq_nil_of_le (by omega)
    simp [hNil]
  | succ prevRem ih =>
    intro index hRem hCall
    have hIdxLt : index.val < groups.val.length := by omega
    rw [all_groups_total_from] at hCall
    obtain ⟨maybeG, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec groups index).ofOk maybeG hGetOk
    cases maybeG with
    | none =>
      rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
      cases hGetSpec
    | some g =>
      dsimp only at hAfterGet
      rw [vec_deref_eq, bind_ok, slice_last_spec, bind_ok] at hAfterGet
      cases hLast : g.rows.val.getLast? with
      | none =>
        simp [vecAsSlice_val, hLast] at hAfterGet
      | some lastRow =>
        simp only [vecAsSlice_val, hLast] at hAfterGet
        obtain ⟨maybeTot, hTotGetOk, hAfterTot⟩ := rustm_bind_eq_ok hAfterGet
        have hTotSpec := (slice_get_usize_spec totals lastRow).ofOk maybeTot hTotGetOk
        cases maybeTot with
        | none => exact Bool.noConfusion (ok_value_inj hAfterTot)
        | some isTot =>
          cases isTot with
          | false =>
            simp only [Bool.false_eq_true, ↓reduceIte] at hAfterTot
            exact Bool.noConfusion (ok_value_inj hAfterTot)
          | true =>
            simp only [↓reduceIte] at hAfterTot
            rw [saturating_add_usize_eq, bind_ok] at hAfterTot
            have hIdxLtMax : index.val < Usize.max := by
              have := groups.property; omega
            have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
              saturating_add_one_val index hIdxLtMax
            have hTail := ih (UScalar.saturating_add index 1#usize) (by omega) hAfterTot
            have hGAt : groups.val[index.val]'hIdxLt = g := by
              rw [List.getElem?_eq_getElem hIdxLt] at hGetSpec
              exact Option.some.inj hGetSpec
            have hDropEq : groups.val.drop index.val = g :: groups.val.drop (index.val + 1) := by
              rw [← hGAt, List.drop_eq_getElem_cons hIdxLt]
            rw [hNextVal] at hTail
            rw [hDropEq]
            intro g' hMem
            cases hMem with
            | head => exact ⟨lastRow, by simpa [vecAsSlice_val] using hLast, hTotSpec⟩
            | tail _ hInTail => exact hTail g' hInTail

/-- Soundness of Hax-extracted `decision.all_groups_total`. -/
theorem all_groups_total_sound
    (groups : Slice DecisionGroup) (totals : Slice Bool)
    (hCall : all_groups_total groups totals = ok true) :
    ∀ g ∈ groups.val,
      ∃ lastRow : Std.Usize,
        g.rows.val.getLast? = some lastRow ∧
        totals.val[lastRow.val]? = some true := by
  unfold all_groups_total at hCall
  have hRes := all_groups_total_from_sound groups totals groups.val.length 0#usize (by simp) hCall
  simpa using hRes

private theorem strictlyIncreasing_append_singleton
    {xs : List Nat} {x : Nat}
    (hInc : StrictlyIncreasing xs)
    (hGt : ∀ y ∈ xs, y < x) :
    StrictlyIncreasing (xs ++ [x]) := by
  induction xs with
  | nil => trivial
  | cons a rest ih =>
    cases rest with
    | nil =>
      exact ⟨hGt a List.mem_cons_self, trivial⟩
    | cons b tail =>
      exact ⟨hInc.1, ih hInc.2 (fun y hY => hGt y (List.mem_cons_of_mem a hY))⟩

private theorem slice_into_vec_val {α : Type _} (s : Slice α) :
    ∃ v : alloc.vec.Vec α,
      alloc.slice.Slice.into_vec s = ok v ∧
      v.val = s.val := by
  refine ⟨s, ?_, rfl⟩
  simp [alloc.slice.Slice.into_vec, alloc.slice.Dummy.into_vec,
    rust_primitives.sequence.seq_from_boxed_slice, alloc.vec.from_seq]

private theorem build_groups_from_sound
    (heads : Slice DecisionHead) (limit : Std.Usize)
    (hLimitLe : limit.val ≤ heads.val.length)
    (hNoAnyInLimit : ∀ pos, pos < limit.val → heads.val[pos]? ≠ some DecisionHead.Any) :
    ∀ (rem : Nat) (index : Std.Usize) (accGroups outGroups : alloc.vec.Vec DecisionGroup),
      index.val ≤ limit.val →
      limit.val - index.val = rem →
      (accGroups.val.map fun g => g.head).Nodup →
      (∀ g ∈ accGroups.val,
        g.head ≠ DecisionHead.Any ∧
        g.rows.val ≠ [] ∧
        StrictlyIncreasing (g.rows.val.map fun r => r.val) ∧
        ∀ r ∈ g.rows.val, r.val < index.val ∧ heads.val[r.val]? = some g.head) →
      (∀ rowIndex, rowIndex < index.val →
        ∃ g ∈ accGroups.val, ∃ r ∈ g.rows.val, r.val = rowIndex) →
      build_groups_from heads limit index accGroups = ok outGroups →
      (outGroups.val.map fun g => g.head).Nodup ∧
      (∀ g ∈ outGroups.val,
        g.head ≠ DecisionHead.Any ∧
        g.rows.val ≠ [] ∧
        StrictlyIncreasing (g.rows.val.map fun r => r.val) ∧
        ∀ r ∈ g.rows.val, r.val < limit.val ∧ heads.val[r.val]? = some g.head) ∧
      (∀ rowIndex, rowIndex < limit.val →
        ∃ g ∈ outGroups.val, ∃ r ∈ g.rows.val, r.val = rowIndex) := by
  intro rem
  induction rem with
  | zero =>
    intro index accGroups outGroups hLe hRem hNodup hValid hCov hCall
    have hGe : index ≥ limit := by
      change limit.bv ≤ index.bv
      rw [BitVec.le_def]
      change limit.val ≤ index.val
      omega
    rw [build_groups_from] at hCall
    simp only [hGe, ↓reduceIte] at hCall
    have hEq := ok_value_inj hCall
    subst hEq
    have hIdxEq : index.val = limit.val := by omega
    rw [← hIdxEq]
    exact ⟨hNodup, hValid, hCov⟩
  | succ prevRem ih =>
    intro index accGroups outGroups hLe hRem hNodup hValid hCov hCall
    have hIdxLtLimit : index.val < limit.val := by omega
    have hIdxLtHeads : index.val < heads.val.length := Nat.lt_of_lt_of_le hIdxLtLimit hLimitLe
    have hNotGe : ¬ (index ≥ limit) := by
      change ¬ (limit.bv ≤ index.bv)
      rw [BitVec.le_def]
      change ¬ (limit.val ≤ index.val)
      omega
    rw [build_groups_from] at hCall
    simp only [hNotGe, ↓reduceIte] at hCall
    obtain ⟨maybeHead, hGetOk, hAfterGet⟩ := rustm_bind_eq_ok hCall
    have hGetSpec := (slice_get_usize_spec heads index).ofOk maybeHead hGetOk
    cases maybeHead with
    | none =>
      rw [List.getElem?_eq_getElem hIdxLtHeads] at hGetSpec
      cases hGetSpec
    | some headVal =>
      dsimp only at hAfterGet
      have hHeadNotAny : headVal ≠ DecisionHead.Any := by
        intro hAny
        rw [hAny] at hGetSpec
        exact hNoAnyInLimit index.val hIdxLtLimit hGetSpec
      rw [vec_deref_eq, bind_ok] at hAfterGet
      obtain ⟨foundSlot, hFindEq, hAfterFind⟩ := rustm_bind_eq_ok hAfterGet
      have hFindSpec := find_group_sound (vecAsSlice accGroups) headVal foundSlot hFindEq
      obtain ⟨groups1, hUpdEq, hAfterUpd⟩ := rustm_bind_eq_ok hAfterFind
      rw [saturating_add_usize_eq, bind_ok] at hAfterUpd
      have hIdxLtMax : index.val < Usize.max := by
        have := heads.property; omega
      have hNextVal : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
        saturating_add_one_val index hIdxLtMax
      cases foundSlot with
      | none =>
        simp only [lift, bind_ok] at hUpdEq
        obtain ⟨singletonRows, hIntoVecEq, hSingletonVal⟩ :=
          slice_into_vec_val (Array.to_slice (Array.make 1#usize [index]))
        rw [hIntoVecEq, bind_ok] at hUpdEq
        have hPushVal : groups1.val = accGroups.val ++ [{ head := headVal, rows := singletonRows }] :=
          (vec_push_succeeds accGroups { head := headVal, rows := singletonRows }).ofOk groups1 hUpdEq
        have hRowsEqSingle : singletonRows.val = [index] := by
          rw [hSingletonVal]
          change (Array.make 1#usize [index]).val = [index]
          exact Array.from_val _ _
        have hNodup1 : (groups1.val.map fun g => g.head).Nodup := by
          rw [hPushVal, List.map_append, List.map_singleton, List.nodup_append]
          refine ⟨hNodup, List.nodup_singleton _, ?_⟩
          intro h1 hH1 h2 hH2 hEq
          simp only [List.mem_singleton] at hH2
          subst hH2; subst hEq
          obtain ⟨g, hGMem, hGHead⟩ := List.mem_map.mp hH1
          exact hFindSpec g (by simpa [vecAsSlice_val] using hGMem) hGHead
        have hValid1 : ∀ g ∈ groups1.val,
            g.head ≠ DecisionHead.Any ∧
            g.rows.val ≠ [] ∧
            StrictlyIncreasing (g.rows.val.map fun r => r.val) ∧
            ∀ r ∈ g.rows.val, r.val < (UScalar.saturating_add index 1#usize).val ∧ heads.val[r.val]? = some g.head := by
          intro g hMem
          rw [hPushVal, List.mem_append, List.mem_singleton] at hMem
          rcases hMem with hOld | rfl
          · obtain ⟨hNA, hNE, hInc, hRows⟩ := hValid g hOld
            exact ⟨hNA, hNE, hInc, fun r hR => ⟨by have := (hRows r hR).1; omega, (hRows r hR).2⟩⟩
          · refine ⟨hHeadNotAny, by simp [hRowsEqSingle], by simp [hRowsEqSingle, StrictlyIncreasing], ?_⟩
            intro r hR
            simp only [hRowsEqSingle, List.mem_singleton] at hR
            subst hR
            exact ⟨by omega, hGetSpec⟩
        have hCov1 : ∀ rowIndex, rowIndex < (UScalar.saturating_add index 1#usize).val →
            ∃ g ∈ groups1.val, ∃ r ∈ g.rows.val, r.val = rowIndex := by
          intro rowIndex hRowLt
          by_cases hEqIdx : rowIndex = index.val
          · subst hEqIdx
            refine ⟨{ head := headVal, rows := singletonRows }, ?_, index, ?_, rfl⟩
            · rw [hPushVal]; exact List.mem_append_right _ List.mem_cons_self
            · simp [hRowsEqSingle]
          · obtain ⟨g, hGMem, r, hRMem, hRVal⟩ := hCov rowIndex (by omega)
            exact ⟨g, by rw [hPushVal]; exact List.mem_append_left _ hGMem, r, hRMem, hRVal⟩
        exact ih (UScalar.saturating_add index 1#usize) groups1 outGroups
          (by omega) (by omega) hNodup1 hValid1 hCov1 hAfterUpd
      | some slot =>
        obtain ⟨hSlotInSlice, hSlotHead⟩ := hFindSpec
        have hSlotIn : slot.val < accGroups.val.length := by simpa [vecAsSlice_val] using hSlotInSlice
        obtain ⟨⟨derefSlice, derefBack⟩, hDerefEq, hAfterDeref⟩ := rustm_bind_eq_ok hUpdEq
        have hDerefSpec : derefSlice = vecAsSlice accGroups ∧
            (∀ u : Slice DecisionGroup, derefBack u = u) := by
          have hEq := hDerefEq.symm.trans (vec_deref_mut_eq accGroups)
          rcases Prod.mk.inj (ok_value_inj hEq) with ⟨hS, hB⟩
          exact ⟨hS, fun u => congrFun hB u⟩
        rcases hDerefSpec with ⟨hDerefSliceEq, hBackId⟩
        set oldGroup : DecisionGroup := accGroups.val[slot.val]'hSlotIn
        have hGetElem : accGroups.val[slot.val]? = some oldGroup :=
          List.getElem?_eq_getElem hSlotIn
        have hSlotLtSlice : slot < Slice.len (vecAsSlice accGroups) := by
          simpa [Slice.len, vecAsSlice_val] using hSlotIn
        have hStepDeref :
            (do
              let v ← alloc.vec.Vec.push oldGroup.rows index
              ok ((vecAsSlice accGroups).set slot { oldGroup with rows := v })) = ok groups1 := by
          rw [hDerefSliceEq] at hAfterDeref
          simp only [core.slice.Slice.get_mut,
            core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get_mut,
            rust_primitives.slice.slice_length, rust_primitives.slice.slice_index_mut,
            Slice.index_mut_usize, Slice.index_usize] at hAfterDeref
          simpa [hSlotIn, hBackId, hGetElem, vecAsSlice_val] using hAfterDeref
        obtain ⟨newRows, hPushRowsEq, hAfterPushRows⟩ := rustm_bind_eq_ok hStepDeref
        have hNewRowsVal : newRows.val = oldGroup.rows.val ++ [index] :=
          (vec_push_succeeds oldGroup.rows index).ofOk newRows hPushRowsEq
        have hGroups1Eq : groups1 = (vecAsSlice accGroups).set slot { oldGroup with rows := newRows } :=
          (ok_value_inj hAfterPushRows).symm
        have hGroups1Val : groups1.val = accGroups.val.set slot.val { oldGroup with rows := newRows } := by
          rw [hGroups1Eq]
          simp [vecAsSlice_val]
        have hOldGroupMem : oldGroup ∈ accGroups.val := List.getElem_mem hSlotIn
        have hOldHeadEq : oldGroup.head = headVal := by simpa [oldGroup, vecAsSlice_val] using hSlotHead
        have hHeadsSame : (groups1.val.map fun g => g.head) = (accGroups.val.map fun g => g.head) := by
          apply List.ext_getElem
          · simp [hGroups1Val]
          · intro k hK1 hK2
            simp only [List.getElem_map, hGroups1Val]
            by_cases hEqSlot : k = slot.val
            · subst hEqSlot
              simp [oldGroup]
            · simp [List.getElem_set_ne (Ne.symm hEqSlot)]
        have hNodup1 : (groups1.val.map fun g => g.head).Nodup := by
          rw [hHeadsSame]; exact hNodup
        have hValid1 : ∀ g ∈ groups1.val,
            g.head ≠ DecisionHead.Any ∧
            g.rows.val ≠ [] ∧
            StrictlyIncreasing (g.rows.val.map fun r => r.val) ∧
            ∀ r ∈ g.rows.val, r.val < (UScalar.saturating_add index 1#usize).val ∧ heads.val[r.val]? = some g.head := by
          intro g hMem
          obtain ⟨k, hKLt, hAtK⟩ := List.mem_iff_getElem.mp hMem
          have hKLtAcc : k < accGroups.val.length := by simpa [hGroups1Val] using hKLt
          by_cases hEqSlot : k = slot.val
          · subst hEqSlot
            have hGEq : g = { oldGroup with rows := newRows } := by
              rw [← hAtK]
              simp [hGroups1Val]
            subst hGEq
            obtain ⟨hNA, _, hInc, hRows⟩ := hValid oldGroup hOldGroupMem
            refine ⟨hNA, by simp [hNewRowsVal], ?_, ?_⟩
            · rw [hNewRowsVal, List.map_append, List.map_singleton]
              apply strictlyIncreasing_append_singleton hInc
              intro y hY
              obtain ⟨r, hRMem, rfl⟩ := List.mem_map.mp hY
              exact (hRows r hRMem).1
            · intro r hR
              rw [hNewRowsVal, List.mem_append, List.mem_singleton] at hR
              rcases hR with hROld | rfl
              · exact ⟨by have := (hRows r hROld).1; omega, (hRows r hROld).2⟩
              · exact ⟨by omega, by rw [hOldHeadEq]; exact hGetSpec⟩
          · have hGEq : g = accGroups.val[k]'hKLtAcc := by
              rw [← hAtK]
              simp [hGroups1Val, List.getElem_set_ne (Ne.symm hEqSlot)]
            have hGMemOld : g ∈ accGroups.val := by rw [hGEq]; exact List.getElem_mem hKLtAcc
            obtain ⟨hNA, hNE, hInc, hRows⟩ := hValid g hGMemOld
            exact ⟨hNA, hNE, hInc, fun r hR => ⟨by have := (hRows r hR).1; omega, (hRows r hR).2⟩⟩
        have hCov1 : ∀ rowIndex, rowIndex < (UScalar.saturating_add index 1#usize).val →
            ∃ g ∈ groups1.val, ∃ r ∈ g.rows.val, r.val = rowIndex := by
          intro rowIndex hRowLt
          by_cases hEqIdx : rowIndex = index.val
          · subst hEqIdx
            have hUpdMem : { oldGroup with rows := newRows } ∈ groups1.val := by
              rw [hGroups1Val]
              exact List.mem_iff_getElem.mpr ⟨slot.val, by simp [hSlotIn], by simp⟩
            refine ⟨{ oldGroup with rows := newRows }, hUpdMem, index, ?_, rfl⟩
            rw [hNewRowsVal]; exact List.mem_append_right _ List.mem_cons_self
          · obtain ⟨g, hGMem, r, hRMem, hRVal⟩ := hCov rowIndex (by omega)
            obtain ⟨k, hKLt, hAtK⟩ := List.mem_iff_getElem.mp hGMem
            by_cases hEqSlot : k = slot.val
            · subst hEqSlot
              have hGIsOld : g = oldGroup := by rw [← hAtK]
              subst hGIsOld
              have hUpdMem : { oldGroup with rows := newRows } ∈ groups1.val := by
                rw [hGroups1Val]
                exact List.mem_iff_getElem.mpr ⟨slot.val, by simp [hSlotIn], by simp⟩
              exact ⟨{ oldGroup with rows := newRows }, hUpdMem, r,
                by rw [hNewRowsVal]; exact List.mem_append_left _ hRMem, hRVal⟩
            · have hGMemNew : g ∈ groups1.val := by
                rw [hGroups1Val]
                refine List.mem_iff_getElem.mpr ⟨k, by simp [hKLt], ?_⟩
                simp [List.getElem_set_ne (Ne.symm hEqSlot), hAtK]
              exact ⟨g, hGMemNew, r, hRMem, hRVal⟩
        exact ih (UScalar.saturating_add index 1#usize) groups1 outGroups
          (by omega) (by omega) hNodup1 hValid1 hCov1 hAfterUpd

/-- **Planner Soundness Theorem (`plan_groups`)**: Whenever Hax-extracted
    `decision.plan_groups` returns `ok (Some plan)`, the resulting plan
    satisfies `ValidGroupPlan`, and hence by
    `valid_group_plan_preserves_first_match_wins` preserves exact
    first-match-wins semantics. -/
theorem plan_groups_sound
    (heads : Slice DecisionHead) (totals : Slice Bool) (plan : DecisionPlan)
    (hPlan : plan_groups heads totals = ok (core.option.Option.Some plan)) :
    ValidGroupPlan heads.val totals.val plan.groups.val plan.has_default := by
  unfold plan_groups at hPlan
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hPlan
  simp only [bind_ok] at hPlan
  by_cases hLenEq : Slice.len heads = Slice.len totals
  · simp only [hLenEq, ↓reduceIte] at hPlan
    have hSameLen : heads.val.length = totals.val.length := by
      have := congrArg UScalar.val hLenEq
      simpa [Slice.len] using this
    obtain ⟨maybeDef, hValEq, hAfterVal⟩ := rustm_bind_eq_ok hPlan
    cases maybeDef with
    | none => cases ok_value_inj hAfterVal
    | some hasDefault =>
      have ⟨hAtLeastTwo, hNoEarlyAny, hLastDefault⟩ :=
        validate_heads_sound heads hasDefault hValEq
      obtain ⟨tested, hTestedEq, hAfterTested⟩ := rustm_bind_eq_ok hAfterVal
      have hTestedVal : tested.val = if hasDefault then heads.val.length - 1 else heads.val.length := by
        cases hasDefault with
        | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hTestedEq ⊢
          have hEq := ok_value_inj hTestedEq
          rw [← hEq]; simp [Slice.len, hSameLen]
        | true =>
          simp only [↓reduceIte] at hTestedEq ⊢
          unfold core.num.Usize.saturating_sub rust_primitives.arithmetic.saturating_sub_usize at hTestedEq
          have hEq := ok_value_inj hTestedEq
          rw [← hEq]
          have h1 : (1#usize : Std.Usize).val = 1 := by decide
          have hTLen : (Slice.len totals).val = heads.val.length := by simp [Slice.len, hSameLen]
          have hBound := (Slice.len totals).hBounds
          change (BitVec.ofNat UScalarTy.Usize.numBits ((Slice.len totals).val - (1#usize).val)).toNat =
            heads.val.length - 1
          rw [BitVec.toNat_ofNat, hTLen, h1, Nat.mod_eq_of_lt (by omega)]
      have hTestedLeHeads : tested.val ≤ heads.val.length := by
        cases hasDefault <;> simp only [↓reduceIte, Bool.false_eq_true] at hTestedVal <;> omega
      have hNoAnyInTested : ∀ pos, pos < tested.val → heads.val[pos]? ≠ some DecisionHead.Any := by
        intro pos hPos
        cases hDef : hasDefault with
        | true =>
          have hLt : pos < heads.val.length - 1 := by simpa [hTestedVal, hDef] using hPos
          exact hNoEarlyAny pos hLt
        | false =>
          have hLt : pos < heads.val.length := by simpa [hTestedVal, hDef] using hPos
          by_cases hLast : pos = heads.val.length - 1
          · subst hLast
            intro hEqAny
            have hT := hLastDefault.mp hEqAny
            rw [hDef] at hT; cases hT
          · exact hNoEarlyAny pos (by omega)
      unfold alloc.vec.Vec.new at hAfterTested
      have hEmp : rust_primitives.sequence.seq_empty DecisionGroup = ok (emptyVec DecisionGroup) := rfl
      rw [hEmp, bind_ok] at hAfterTested
      simp only [bind_ok] at hAfterTested
      obtain ⟨groups, hBuildEq, hAfterBuild⟩ := rustm_bind_eq_ok hAfterTested
      have ⟨hNodup, hGroupProps, hCovered⟩ :=
        build_groups_from_sound heads tested hTestedLeHeads hNoAnyInTested
          tested.val 0#usize (emptyVec DecisionGroup) groups
          (Nat.zero_le _) (by simp)
          (by simp [emptyVec_val])
          (fun g hMem => by simp [emptyVec_val] at hMem)
          (fun rowIdx hLt => by simp at hLt)
          hBuildEq
      unfold alloc.vec.Vec.len rust_primitives.sequence.seq_len at hAfterBuild
      simp only [bind_ok] at hAfterBuild
      by_cases hLt2 : Slice.len groups < 2#usize
      · simp only [hLt2, ↓reduceIte] at hAfterBuild
        cases ok_value_inj hAfterBuild
      · simp only [hLt2, ↓reduceIte] at hAfterBuild
        have hAtLeastTwoGroups : 2 ≤ groups.val.length := by
          change ¬ ((Slice.len groups).bv < (2#usize : Std.Usize).bv) at hLt2
          rw [BitVec.lt_def] at hLt2
          have h2 : (2#usize : Std.Usize).val = 2 := by decide
          have hGLen : (Slice.len groups).val = groups.val.length := by simp [Slice.len]
          change ¬ ((Slice.len groups).val < (2#usize : Std.Usize).val) at hLt2
          omega
        rw [vec_deref_eq, bind_ok] at hAfterBuild
        obtain ⟨allTot, hTotEq, hAfterTot⟩ := rustm_bind_eq_ok hAfterBuild
        cases allTot with
        | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hAfterTot
          cases ok_value_inj hAfterTot
        | true =>
          simp only [↓reduceIte] at hAfterTot
          have hPlanEq : { groups := groups, has_default := hasDefault } = plan :=
            Option.some.inj (ok_value_inj hAfterTot)
          subst hPlanEq
          have hLastTotals := all_groups_total_sound (vecAsSlice groups) totals hTotEq
          refine ⟨hSameLen, hAtLeastTwo, hNoEarlyAny, hLastDefault, hAtLeastTwoGroups,
            hNodup, ?_, by simpa [hTestedVal] using hCovered⟩
          dsimp only
          intro g hGMem
          obtain ⟨hNA, hNE, hInc, hRows⟩ := hGroupProps g hGMem
          have hLast := hLastTotals g (by simpa [vecAsSlice_val] using hGMem)
          exact ⟨hNA, hNE, hInc, by simpa [hTestedVal] using hRows, hLast⟩
  · simp only [hLenEq, ↓reduceIte] at hPlan
    cases ok_value_inj hPlan

end BuriKernel.Verification.Decision
