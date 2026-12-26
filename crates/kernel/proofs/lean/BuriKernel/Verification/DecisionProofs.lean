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

end BuriKernel.Verification.Decision
