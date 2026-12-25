import BuriKernel.Verification.ExhaustivenessSpec

/-!
# First-Principles Soundness Proofs for Buri's Exhaustiveness Kernel

Every theorem in this file proves properties directly about the **Rust code
extracted by Hax/Aeneas** (`BuriKernel.Extraction.Funs`) — not a hand-written
model of it.

Main results proved here:
1. `plainly_covered_finite_sound`:
   Whenever `plainly_covered_finite` returns `true`, every variant `0 ..< count`
   is covered and every arm is reachable (no duplicates, no out-of-bounds tags,
   no arm after a wildcard, and any wildcard is reachable).
2. `specialize_matrix_sound` and `default_matrix_sound`:
   Coverage of the specialized or default matrix lifts back to coverage of the
   original matrix.
3. `expand_top_disjuncts_sound`:
   Flattening top-level `Or` patterns never introduces a spurious match.
4. `is_useful_false_implies_covered`:
   Maranget's completeness theorem directly on the extracted Rust `is_useful`:
   if `is_useful` returns `false`, then every well-typed tuple of runtime values
   matched by the candidate vector is covered by the matrix.
5. `is_exhaustive_sound`:
   Headline theorem directly on the extracted Rust `is_exhaustive`:
   if `is_exhaustive` returns `true`, then every well-typed runtime value of the
   scrutinee type is matched by at least one arm pattern.

Variable names are intentionally descriptive to keep the proofs accessible to
readers who are not Lean specialists.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM ControlFlow
open buri_kernel.exhaustiveness

namespace BuriKernel.Verification.Exhaustiveness

/-! ## Section 1: Core `RustM` Partial-Soundness Combinators

A Rust computation satisfies `SucceedsWith computation postcondition` when,
whenever it finishes normally with `ok output` (as opposed to panicking on
allocator overflow), `postcondition output` holds.
-/

/-- Partial-correctness judgment on a `RustM` computation. -/
structure SucceedsWith {Output : Type _} (computation : RustM Output) (postcondition : Output → Prop) :
    Prop where
  ofOk : ∀ (output : Output), computation = ok output → postcondition output

theorem succeedsWith_of_ok
    {Output : Type _} {value : Output} {postcondition : Output → Prop}
    (holds : postcondition value) :
    SucceedsWith (ok value) postcondition := by
  refine ⟨fun output eqResult => ?_⟩
  have eqValue : value = output := by
    have hOk := congrArg Option.ofRustM eqResult
    simp [Option.ofRustM, RustM.match.ok] at hOk
    exact hOk
  exact eqValue ▸ holds

theorem succeedsWith_of_bind_ok
    {First Second : Type _} {value : First} {continuation : First → RustM Second}
    {postcondition : Second → Prop}
    (hCont : SucceedsWith (continuation value) postcondition) :
    SucceedsWith (Std.bind (ok value) continuation) postcondition := by
  rw [bind_ok]
  exact hCont

theorem succeedsWith_fail
    {Output : Type _} {err : Error} {postcondition : Output → Prop} :
    SucceedsWith (fail err) postcondition := by
  refine ⟨fun output eqResult => ?_⟩
  have hCheck := congrArg Option.ofRustM eqResult
  simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck

/-- Helper: an index where `list[idx]? = some val` is strictly less than `list.length`. -/
private theorem index_lt_of_getElem?_eq_some {Elem : Type _} {items : List Elem}
    {index : Nat} {value : Elem} (hGet : items[index]? = some value) :
    index < items.length := by
  by_contra hGe
  rw [List.getElem?_eq_none (Nat.le_of_not_lt hGe)] at hGet
  cases hGet

theorem rustm_std_bind_eq_ok
    {First Second : Type _}
    {firstStep : RustM First}
    {continuation : First → RustM Second}
    {finalOutput : Second}
    (eqBind : Std.bind firstStep continuation = ok finalOutput) :
    ∃ (intermediate : First),
      firstStep = ok intermediate ∧ continuation intermediate = ok finalOutput := by
  cases hView : firstStep.match with
  | ok intermediate =>
      have hFirst : firstStep = ok intermediate := RustM.match.isOk.mp hView
      rw [hFirst, bind_ok] at eqBind
      exact ⟨intermediate, hFirst, eqBind⟩
  | vis effect next =>
      have hFirst : firstStep = RustM.vis effect next := RustM.match.isVis.mp hView
      rw [hFirst, bind_vis] at eqBind
      have hCheck := congrArg Option.ofRustM eqBind
      simp [Option.ofRustM, RustM.match.vis, RustM.match.ok] at hCheck
  | div =>
      have hFirst : firstStep = RustM.div := RustM.match.isDiv.mp hView
      rw [hFirst, bind_div] at eqBind
      have hCheck := congrArg Option.ofRustM eqBind
      simp [Option.ofRustM, RustM.match.div, RustM.match.ok] at hCheck

theorem rustm_bind_eq_ok
    {First Second : Type _}
    {firstStep : RustM First}
    {continuation : First → RustM Second}
    {finalOutput : Second}
    (eqBind : Std.bind firstStep continuation = ok finalOutput) :
    ∃ (intermediate : First),
      firstStep = ok intermediate ∧ continuation intermediate = ok finalOutput :=
  rustm_std_bind_eq_ok eqBind

theorem succeedsWith_bind
    {First Second : Type _}
    {firstStep : RustM First}
    {continuation : First → RustM Second}
    {firstPost : First → Prop}
    {finalPost : Second → Prop}
    (firstValid : SucceedsWith firstStep firstPost)
    (contValid : ∀ (intermediate : First), firstPost intermediate →
      SucceedsWith (continuation intermediate) finalPost) :
    SucceedsWith (Std.bind firstStep continuation) finalPost := by
  refine ⟨fun finalOutput eqBind => ?_⟩
  obtain ⟨intermediate, eqFirst, eqCont⟩ := rustm_bind_eq_ok eqBind
  exact (contValid intermediate (firstValid.ofOk intermediate eqFirst)).ofOk finalOutput eqCont

theorem succeedsWith_mono
    {Output : Type _}
    {computation : RustM Output}
    {stronger weaker : Output → Prop}
    (holds : SucceedsWith computation stronger)
    (implies : ∀ (output : Output), stronger output → weaker output) :
    SucceedsWith computation weaker :=
  ⟨fun output eqResult => implies output (holds.ofOk output eqResult)⟩

/-- Loop rule for `SucceedsWith` using a decreasing natural-number measure. -/
theorem succeedsWith_loop_decr_nat
    {State Result : Type _}
    (measure : State → Nat)
    (invariant : State → Prop)
    (postcondition : Result → Prop)
    (stepBody : State → RustM (ControlFlow State Result))
    (initialState : State)
    (stepPreserves :
      ∀ (currentState : State),
        invariant currentState →
        SucceedsWith (stepBody currentState) fun stepOutcome =>
          match stepOutcome with
          | ControlFlow.done finalResult => postcondition finalResult
          | ControlFlow.cont nextState =>
              invariant nextState ∧ measure nextState < measure currentState)
    (initialValid : invariant initialState) :
    SucceedsWith (loop stepBody initialState) postcondition := by
  suffices ∀ (bound : Nat) (currentState : State),
      measure currentState = bound →
      invariant currentState →
      SucceedsWith (loop stepBody currentState) postcondition by
    exact this (measure initialState) initialState rfl initialValid
  intro bound
  induction bound using Nat.strong_induction_on with
  | _ bound inductiveHyp =>
      intro currentState eqMeasure currentValid
      refine ⟨fun finalOutput eqLoop => ?_⟩
      rw [loop] at eqLoop
      obtain ⟨stepOutcome, eqStep, eqNext⟩ := rustm_std_bind_eq_ok eqLoop
      have stepFact := (stepPreserves currentState currentValid).ofOk stepOutcome eqStep
      cases stepOutcome with
      | done doneValue =>
          have eqDone : doneValue = finalOutput := by
            have hOk := congrArg Option.ofRustM eqNext
            simp [Option.ofRustM, RustM.match.ok] at hOk
            exact hOk
          exact eqDone ▸ stepFact
      | cont nextState =>
          obtain ⟨nextValid, measureDrops⟩ := stepFact
          rw [eqMeasure] at measureDrops
          exact (inductiveHyp (measure nextState) measureDrops nextState rfl nextValid).ofOk
            finalOutput eqNext

/-! ## Section 2: Bridge Lemmas for Hax `CoreModels` Operations

Small, self-contained lemmas connecting the extracted `CoreModels` operations
(`Slice.get`, `Slice.first`, `Vec.push`, `Vec.extend_from_slice`,
`Usize.saturating_add`, `PatternPool.node`, `Constructor.eq`) to standard Lean
`List` operations.
-/

private theorem ok_inj {α : Type _} {left right : α}
    (hEq : (ok left : RustM α) = ok right) : left = right := by
  have hOk := congrArg Option.ofRustM hEq
  simp [Option.ofRustM, RustM.match.ok] at hOk
  exact hOk

private theorem usize_max_eq : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

private theorem usize_val_le_max (value : Std.Usize) : value.val ≤ Usize.max := by
  have hBound := value.hBounds
  have hMax := usize_max_eq
  omega

theorem saturating_add_usize_eq (left right : Std.Usize) :
    core.num.Usize.saturating_add left right = ok (UScalar.saturating_add left right) := rfl

theorem saturating_add_one_val (index : Std.Usize) (notMax : index.val < Usize.max) :
    (UScalar.saturating_add index 1#usize).val = index.val + 1 := by
  have hOne : (1#usize).val = 1 := by decide
  have hPowPos : 0 < 2 ^ UScalarTy.Usize.numBits := Nat.two_pow_pos _
  have hMaxDef := usize_max_eq
  change (BitVec.ofNat UScalarTy.Usize.numBits
    (min (UScalar.max UScalarTy.Usize) (index.val + (1#usize).val))).toNat = index.val + 1
  rw [BitVec.toNat_ofNat, hOne]
  have hMaxEq : UScalar.max UScalarTy.Usize = Usize.max := by
    rw [hMaxDef]
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalar.max, UScalarTy.numBits, hBits]
  rw [hMaxEq]
  have hMin : min Usize.max (index.val + 1) = index.val + 1 := Nat.min_eq_right (by omega)
  rw [hMin]
  exact Nat.mod_eq_of_lt (by omega)

/-- Empty `alloc.vec.Vec` with exact type `alloc.vec.Vec Elem`. -/
def emptyVec (Elem : Type _) : alloc.vec.Vec Elem := Slice.new Elem

@[simp] theorem emptyVec_val (Elem : Type _) : (emptyVec Elem).val = [] := rfl

/-- View of an `alloc.vec.Vec` with exact type `Slice Elem` (keeps `rw [vec_deref_eq, bind_ok]` exact). -/
def vecAsSlice {Elem : Type _} (vecValue : alloc.vec.Vec Elem) : Slice Elem := vecValue

@[simp] theorem vecAsSlice_val {Elem : Type _} (vecValue : alloc.vec.Vec Elem) :
    (vecAsSlice vecValue).val = vecValue.val := rfl

theorem vec_deref_eq {Elem : Type _} (vecValue : alloc.vec.Vec Elem) :
    alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref vecValue = ok (vecAsSlice vecValue) := rfl

theorem vec_deref_mut_eq {Elem : Type _} (vecValue : alloc.vec.Vec Elem) :
    alloc.vec.Vec.Insts.CoreOpsDerefDerefMutSlice.deref_mut vecValue =
      ok (vecAsSlice vecValue, fun updatedSlice => updatedSlice) := by
  unfold alloc.vec.Vec.Insts.CoreOpsDerefDerefMutSlice.deref_mut
    alloc.vec.Vec.as_mut_slice rust_primitives.sequence.seq_to_slice_mut
  exact bind_ok (vecAsSlice vecValue, fun updatedSlice => updatedSlice) _

theorem slice_from_val {Elem : Type _} (items : List Elem) (hLen : items.length ≤ Usize.max) :
    (Slice.from items hLen).val = items := by
  simp [Slice.from, Slice.val, Data.ListN.ListN.from_to_inverse]

theorem vec_new_eq (Elem : Type _) :
    alloc.vec.Vec.new Elem = ok (emptyVec Elem) := by
  unfold alloc.vec.Vec.new rust_primitives.sequence.seq_empty
  exact bind_ok (emptyVec Elem) ok

theorem vec_with_capacity_eq (Elem : Type _) (capacity : Std.Usize) :
    alloc.vec.Vec.with_capacity Elem capacity = ok (emptyVec Elem) := by
  unfold alloc.vec.Vec.with_capacity
  exact vec_new_eq Elem

theorem vec_push_succeeds {Elem : Type _} (vecValue : alloc.vec.Vec Elem) (newElem : Elem) :
    SucceedsWith (alloc.vec.Vec.push vecValue newElem) fun pushed =>
      pushed.val = vecValue.val ++ [newElem] := by
  refine ⟨fun output eqPush => ?_⟩
  unfold alloc.vec.Vec.push at eqPush
  obtain ⟨pushed, eqSeq, eqOut⟩ := rustm_std_bind_eq_ok eqPush
  have hEq : pushed = output := ok_inj eqOut
  subst hEq
  dsimp only [rust_primitives.sequence.seq_push] at eqSeq
  split at eqSeq
  · have hEq := ok_inj eqSeq
    rw [← hEq]
    exact slice_from_val _ _
  · have hCheck := congrArg Option.ofRustM eqSeq
    simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck

theorem vec_extend_from_slice_patternId_succeeds
    (destVec : alloc.vec.Vec PatternId) (sourceSlice : Slice PatternId) :
    SucceedsWith
      (alloc.vec.Vec.extend_from_slice PatternId.Insts.CoreCloneClone destVec sourceSlice)
      fun extended => extended.val = destVec.val ++ sourceSlice.val := by
  refine ⟨fun output eqExtend => ?_⟩
  unfold alloc.vec.Vec.extend_from_slice at eqExtend
  obtain ⟨extended, eqSeq, eqOut⟩ := rustm_std_bind_eq_ok eqExtend
  have hEq : extended = output := ok_inj eqOut
  subst hEq
  have mapCloneEq :
      ∀ (items : List PatternId),
        items.mapM PatternId.Insts.CoreCloneClone.clone = ok items := by
    intro items
    induction items with
    | nil => rfl
    | cons headItem restItems inductiveHyp =>
        simp [List.mapM_cons, PatternId.Insts.CoreCloneClone.clone,
          bind_tc_ok, inductiveHyp, pure]
  dsimp only [rust_primitives.sequence.seq_extend, PatternId.Insts.CoreCloneClone] at eqSeq
  rw [mapCloneEq, RustM.match.ok] at eqSeq
  dsimp only at eqSeq
  split at eqSeq
  · have hEq := ok_inj eqSeq
    rw [← hEq]
    exact slice_from_val _ _
  · have hCheck := congrArg Option.ofRustM eqSeq
    simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck

theorem slice_get_usize_spec {Elem : Type _} (sliceValue : Slice Elem) (index : Std.Usize) :
    SucceedsWith
      (core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Elem) sliceValue index)
      fun maybeElem =>
        match maybeElem with
        | none => sliceValue.val[index.val]? = none
        | some elem => sliceValue.val[index.val]? = some elem := by
  refine ⟨fun output eqGet => ?_⟩
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok] at eqGet
  by_cases inBounds : index.val < sliceValue.val.length
  · have hLt : index < Slice.len sliceValue := by
      simpa [Slice.len] using inBounds
    have hGetElem : sliceValue[index]? = some (sliceValue.val[index.val]'inBounds) := by
      change sliceValue.val[index.val]? = some (sliceValue.val[index.val]'inBounds)
      exact List.getElem?_eq_getElem inBounds
    simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize] at eqGet
    rw [hGetElem] at eqGet
    simp only [bind_ok] at eqGet
    have eqOut : some (sliceValue.val[index.val]'inBounds) = output := by
      have hOk := congrArg Option.ofRustM eqGet
      simp [Option.ofRustM, RustM.match.ok] at hOk
      exact hOk
    rw [← eqOut]
    exact hGetElem
  · have hNotLt : ¬ index < Slice.len sliceValue := by
      simpa [Slice.len] using inBounds
    simp only [hNotLt, ↓reduceIte] at eqGet
    have eqOut : (none : Option Elem) = output := by
      have hOk := congrArg Option.ofRustM eqGet
      simp [Option.ofRustM, RustM.match.ok] at hOk
      exact hOk
    rw [← eqOut]
    exact List.getElem?_eq_none (Nat.le_of_not_lt inBounds)

theorem slice_first_spec {Elem : Type _} (sliceValue : Slice Elem) :
    SucceedsWith (core.slice.Slice.first sliceValue) fun maybeHead =>
      match maybeHead with
      | none => sliceValue.val = []
      | some headElem =>
          ∃ (tailElems : List Elem), sliceValue.val = headElem :: tailElems := by
  refine ⟨fun output eqFirst => ?_⟩
  simp only [core.slice.Slice.first, core.slice.Slice.is_empty,
    core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok] at eqFirst
  cases hList : sliceValue.val with
  | nil =>
      have isZero : Slice.len sliceValue = 0#usize := by
        apply UScalar.eq_of_val_eq
        simp [Slice.len, hList]
      simp only [isZero] at eqFirst
      have eqOut : (none : Option Elem) = output := by
        have hOk := congrArg Option.ofRustM eqFirst
        simp [Option.ofRustM, RustM.match.ok] at hOk
        exact hOk
      rw [← eqOut]
  | cons headElem tailElems =>
      have nonZero : Slice.len sliceValue ≠ 0#usize := by
        intro eqZero
        have hVal := congrArg UScalar.val eqZero
        simp [Slice.len, hList] at hVal
      have hGetZero : sliceValue[0#usize]? = some headElem := by
        change sliceValue.val[0]? = some headElem
        simp [hList]
      simp only [nonZero, rust_primitives.slice.slice_index, Slice.index_usize] at eqFirst
      rw [hGetZero] at eqFirst
      simp only [bind_ok] at eqFirst
      have eqOut : some headElem = output := by
        have hOk := congrArg Option.ofRustM eqFirst
        simp [Option.ofRustM, RustM.match.ok] at hOk
        exact hOk
      rw [← eqOut]
      exact ⟨tailElems, rfl⟩

theorem slice_get_range_from_one_spec {Elem : Type _} (sliceValue : Slice Elem) :
    SucceedsWith
      (core.slice.Slice.get
        (core.ops.range.RangeFromUsize.Insts.CoreSliceIndexSliceIndexSliceSlice Elem)
        sliceValue { start := 1#usize })
      fun maybeTail =>
        match maybeTail with
        | none => sliceValue.val = []
        | some tailSlice => tailSlice.val = sliceValue.val.drop 1 := by
  refine ⟨fun output eqTail => ?_⟩
  simp only [core.slice.Slice.get,
    core.ops.range.RangeFromUsize.Insts.CoreSliceIndexSliceIndexSliceSlice.get,
    rust_primitives.slice.slice_length, bind_ok] at eqTail
  by_cases hasOne : (1#usize) ≤ Slice.len sliceValue
  · have leLen : 1 ≤ sliceValue.val.length := by
      have hOne : (1#usize).val = 1 := by decide
      simpa [Slice.len, hOne] using hasOne
    have hBounds : (1#usize).val ≤ (Slice.len sliceValue).val ∧
        (Slice.len sliceValue).val ≤ sliceValue.val.length := by
      have hOne : (1#usize).val = 1 := by decide
      simp [Slice.len, hOne, leLen]
    simp only [hasOne, ↓reduceIte, rust_primitives.slice.slice_slice,
      Slice.subslice] at eqTail
    split at eqTail
    · simp only [bind_ok] at eqTail
      have eqOut := ok_inj eqTail
      rw [← eqOut]
      change (Slice.from (List.slice (1#usize).val (Slice.len sliceValue).val sliceValue.val) _).val =
        sliceValue.val.drop 1
      rw [slice_from_val]
      have hOne : (1#usize).val = 1 := by decide
      have hLenVal : (Slice.len sliceValue).val = sliceValue.val.length := by simp [Slice.len]
      rw [hOne, hLenVal, List.slice]
      exact List.take_of_length_le (by simp)
    · rename_i hNotBounds
      exact False.elim (hNotBounds hBounds)
  · have ltOne : sliceValue.val.length < 1 := by
      have hOne : (1#usize).val = 1 := by decide
      have hNot : ¬ (1 ≤ sliceValue.val.length) := by
        simpa [Slice.len, hOne] using hasOne
      omega
    simp only [hasOne, ↓reduceIte] at eqTail
    have eqOut : (none : Option (Slice Elem)) = output := by
      have hOk := congrArg Option.ofRustM eqTail
      simp [Option.ofRustM, RustM.match.ok] at hOk
      exact hOk
    rw [← eqOut]
    exact List.eq_nil_of_length_eq_zero (by omega)

theorem option_unwrap_or_tail_val {Elem : Type _}
    (sliceValue : Slice Elem) (maybeTail : Option (Slice Elem))
    (hSpec : match maybeTail with
      | none => sliceValue.val = []
      | some tailSlice => tailSlice.val = sliceValue.val.drop 1) :
    SucceedsWith (core.option.Option.unwrap_or maybeTail (Array.to_slice (Std.Array.empty Elem)))
      fun tailSlice => tailSlice.val = sliceValue.val.drop 1 := by
  cases maybeTail with
  | none =>
      simp only [core.option.Option.unwrap_or]
      apply succeedsWith_of_ok
      rw [hSpec]
      rfl
  | some tailSlice =>
      simp only [core.option.Option.unwrap_or]
      apply succeedsWith_of_ok
      exact hSpec

theorem patternPool_node_spec (patternPool : PatternPool) (patternId : PatternId) :
    SucceedsWith (PatternPool.node patternPool patternId) fun storedNode =>
      storedNode = lookupPatternNode patternPool patternId := by
  unfold PatternPool.node
  rw [vec_deref_eq, bind_ok]
  apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice patternPool.nodes) patternId)
  intro maybeNode hLookup
  cases maybeNode with
  | none =>
      dsimp only at hLookup
      simp only [vecAsSlice_val] at hLookup
      simp only [core.option.Option.unwrap_or, WILDCARD_NODE]
      apply succeedsWith_of_ok
      simp [lookupPatternNode, hLookup]
  | some storedNode =>
      dsimp only at hLookup
      simp only [vecAsSlice_val] at hLookup
      simp only [core.option.Option.unwrap_or]
      apply succeedsWith_of_ok
      simp [lookupPatternNode, hLookup]

private theorem ok_false_ne_ok_true (eqFalseTrue : (ok false : RustM Bool) = ok true) : False := by
  have hOk := congrArg Option.ofRustM eqFalseTrue
  simp [Option.ofRustM, RustM.match.ok] at hOk

private theorem ok_beq_eq_ok_true {Elem : Type _} [BEq Elem] [LawfulBEq Elem]
    {leftElem rightElem : Elem}
    (hEq : (ok (leftElem == rightElem) : RustM Bool) = ok true) :
    leftElem = rightElem := by
  have hOk := congrArg Option.ofRustM hEq
  simp [Option.ofRustM, RustM.match.ok] at hOk
  exact hOk

theorem literalKey_eq_spec (leftKey rightKey : LiteralKey) :
    SucceedsWith (LiteralKey.Insts.CoreCmpPartialEqLiteralKey.eq leftKey rightKey) fun areEqual =>
      areEqual = true → leftKey = rightKey := by
  refine ⟨fun output eqCall hTrue => ?_⟩
  subst hTrue
  cases leftKey <;> cases rightKey <;>
    dsimp only [LiteralKey.Insts.CoreCmpPartialEqLiteralKey.eq,
      core.U64.Insts.CoreCmpPartialEqU64,
      core.U32.Insts.CoreCmpPartialEqU32,
      core.Bool.Insts.CoreCmpPartialEqBool] at eqCall
  all_goals
    split at eqCall
    · first
      | (have hVal := ok_beq_eq_ok_true eqCall; subst hVal; rfl)
      | (rw [bind_ok] at eqCall
         split at eqCall
         · rename_i hLow
           rw [bind_ok] at eqCall
           split at eqCall
           · rename_i hHigh
             have hNeg := ok_beq_eq_ok_true eqCall
             simp only [beq_iff_eq] at hLow hHigh
             subst hLow; subst hHigh; subst hNeg; rfl
           · exact False.elim (ok_false_ne_ok_true eqCall)
         · exact False.elim (ok_false_ne_ok_true eqCall))
      | (have hCheck := congrArg Option.ofRustM eqCall
         simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck)
    · exact False.elim (ok_false_ne_ok_true eqCall)

private theorem isize_small_val (n : Int) (hLo : 0 ≤ n) (hHi : n < 16) :
    (⟨BitVec.ofInt IScalarTy.Isize.numBits n⟩ : Std.Isize).val = n := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [IScalar.val, hBits, BitVec.toInt_ofInt, Int.bmod] <;>
    rw [Int.emod_eq_of_lt (by omega) (by omega)] <;>
    split <;> omega

theorem constructor_eq_spec (leftCtor rightCtor : Constructor) :
    SucceedsWith (Constructor.Insts.CoreCmpPartialEqConstructor.eq leftCtor rightCtor)
      fun areEqual => areEqual = true → leftCtor = rightCtor := by
  refine ⟨fun output eqCall hTrue => ?_⟩
  subst hTrue
  cases leftCtor <;> cases rightCtor <;>
    dsimp only [Constructor.Insts.CoreCmpPartialEqConstructor.eq,
      core.U32.Insts.CoreCmpPartialEqU32,
      core.Usize.Insts.CoreCmpPartialEqUsize,
      core.Bool.Insts.CoreCmpPartialEqBool] at eqCall
  all_goals
    split at eqCall
    · rename_i hDisc
      first
      | rfl
      | (exact congrArg Constructor.Literal ((literalKey_eq_spec _ _).ofOk true eqCall rfl))
      | (have hVal := ok_beq_eq_ok_true eqCall; subst hVal; rfl)
      | (rw [bind_ok] at eqCall
         split at eqCall
         · rename_i hType
           have hVar := ok_beq_eq_ok_true eqCall
           simp only [beq_iff_eq] at hType
           subst hType; subst hVar; rfl
         · exact False.elim (ok_false_ne_ok_true eqCall))
      | (have hV := congrArg IScalar.val hDisc
         change (⟨BitVec.ofInt IScalarTy.Isize.numBits _⟩ : Std.Isize).val =
                (⟨BitVec.ofInt IScalarTy.Isize.numBits _⟩ : Std.Isize).val at hV
         rw [isize_small_val _ (by omega) (by omega), isize_small_val _ (by omega) (by omega)] at hV
         omega)
    · exact False.elim (ok_false_ne_ok_true eqCall)

/-! ## Section 3: Matrix Width Invariant and `PatternMatrix` Operations

Every matrix built by the kernel has a uniform column width:
- When `columnWidth = 0`, all rows are counted in `bare_rows` and `rows` is empty.
- When `columnWidth = restWidth + 1`, `bare_rows = 0` and every row has
  `tail.length = restWidth`.
-/

/-- Uniform column-width invariant for `PatternMatrix`. -/
def MatrixHasWidth (patternMatrix : PatternMatrix) (columnWidth : Nat) : Prop :=
  match columnWidth with
  | 0 => patternMatrix.rows.val = []
  | restWidth + 1 =>
      patternMatrix.bare_rows.val = 0 ∧
      ∀ (row : PatternRow), row ∈ patternMatrix.rows.val → row.tail.val.length = restWidth

theorem patternMatrix_empty_hasWidth (columnWidth : Nat) :
    SucceedsWith PatternMatrix.empty fun emptyMatrix =>
      MatrixHasWidth emptyMatrix columnWidth ∧
      emptyMatrix.rows.val = [] ∧
      emptyMatrix.bare_rows.val = 0 := by
  unfold PatternMatrix.empty
  rw [vec_new_eq, bind_ok]
  apply succeedsWith_of_ok
  refine ⟨?_, rfl, by decide⟩
  cases columnWidth with
  | zero => rfl
  | succ _ =>
      refine ⟨rfl, ?_⟩
      intro row hMem
      change row ∈ ([] : List PatternRow) at hMem
      cases hMem

theorem patternMatrix_is_empty_zero_width
    (patternMatrix : PatternMatrix)
    (zeroWidth : MatrixHasWidth patternMatrix 0) :
    SucceedsWith (PatternMatrix.is_empty patternMatrix) fun isEmpty =>
      isEmpty = false → MatrixCovers patternPool patternMatrix [] := by
  unfold PatternMatrix.is_empty
  simp only [alloc.vec.Vec.is_empty, rust_primitives.sequence.seq_len, bind_ok]
  have hRowsNil : patternMatrix.rows.val = [] := zeroWidth
  have hEmptyRows : Slice.len patternMatrix.rows = 0#usize := by
    apply UScalar.eq_of_val_eq
    simp [Slice.len, hRowsNil]
  simp only [hEmptyRows, decide_true, ↓reduceIte]
  apply succeedsWith_of_ok
  intro hFalse
  change 0 < patternMatrix.bare_rows.val
  by_contra hNotPos
  have hZeroVal : patternMatrix.bare_rows.val = 0 := by omega
  have hEqZero : patternMatrix.bare_rows = 0#usize := UScalar.eq_of_val_eq (by simpa using hZeroVal)
  simp [hEqZero] at hFalse

/-- Pushing a pattern vector of length `columnWidth` preserves `MatrixHasWidth`
    and records the exact row in the resulting matrix. -/
theorem patternMatrix_push_patterns_spec
    (patternPool : PatternPool)
    (patternMatrix : PatternMatrix)
    (patternRowVec : alloc.vec.Vec PatternId)
    (columnWidth : Nat)
    (widthOk : MatrixHasWidth patternMatrix columnWidth)
    (rowLengthOk : patternRowVec.val.length = columnWidth) :
    SucceedsWith (PatternMatrix.push_patterns patternMatrix patternRowVec) fun updatedMatrix =>
      MatrixHasWidth updatedMatrix columnWidth ∧
      (∀ (valueList : List RuntimeValue),
        MatrixCovers patternPool updatedMatrix valueList →
        MatrixCovers patternPool patternMatrix valueList ∨
        PatternListMatches patternPool patternRowVec.val valueList) := by
  unfold PatternMatrix.push_patterns
  rw [vec_deref_eq, bind_ok]
  apply succeedsWith_bind (slice_first_spec (vecAsSlice patternRowVec))
  intro maybeHead hHead
  cases maybeHead with
  | none =>
      rw [saturating_add_usize_eq, bind_ok]
      apply succeedsWith_of_ok
      simp only [vecAsSlice_val] at hHead
      have widthZero : columnWidth = 0 := by simp [hHead] at rowLengthOk; omega
      subst widthZero
      refine ⟨widthOk, ?_⟩
      intro valueList hCovers
      cases valueList with
      | nil =>
          right
          refine ⟨by simp [hHead], ?_⟩
          intro _ _ _ hGet _
          simp [hHead] at hGet
      | cons headValue restValues =>
          left
          exact hCovers
  | some headPattern =>
      obtain ⟨tailPatterns, hVecEq⟩ := hHead
      simp only [vecAsSlice_val] at hVecEq
      have widthSucc : ∃ (restWidth : Nat), columnWidth = restWidth + 1 ∧
          tailPatterns.length = restWidth := by
        cases columnWidth with
        | zero => simp [hVecEq] at rowLengthOk
        | succ restWidth =>
            refine ⟨restWidth, rfl, ?_⟩
            simpa [hVecEq] using rowLengthOk
      obtain ⟨restWidth, rfl, hTailLen⟩ := widthSucc
      apply succeedsWith_bind (slice_get_range_from_one_spec (vecAsSlice patternRowVec))
      intro maybeTail hMaybeTail
      have hEmptySliceEq : core.array.Array.as_slice (Std.Array.empty PatternId) = ok (Array.to_slice (Std.Array.empty PatternId)) := rfl
      rw [hEmptySliceEq, bind_ok]
      apply succeedsWith_bind (option_unwrap_or_tail_val (vecAsSlice patternRowVec) maybeTail hMaybeTail)
      intro tailSlice hTailSlice
      simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
        vec_with_capacity_eq, bind_ok]
      apply succeedsWith_bind (vec_extend_from_slice_patternId_succeeds (emptyVec PatternId) tailSlice)
      intro tailVec hTailVec
      have hTailVal : tailVec.val = tailPatterns := by
        simp [hTailVec, hTailSlice, vecAsSlice_val, hVecEq]
      apply succeedsWith_bind
        (vec_push_succeeds patternMatrix.rows { head := headPattern, tail := tailVec })
      intro updatedRows hUpdatedRows
      apply succeedsWith_of_ok
      refine ⟨?_, ?_⟩
      · refine ⟨widthOk.1, ?_⟩
        intro row hMem
        rw [hUpdatedRows] at hMem
        simp only [List.mem_append, List.mem_singleton] at hMem
        cases hMem with
        | inl oldMem => exact widthOk.2 row oldMem
        | inr newEq =>
            subst newEq
            simpa [hTailVal] using hTailLen
      · intro valueList hCovers
        cases valueList with
        | nil =>
            left
            exact hCovers
        | cons headValue restValues =>
            obtain ⟨row, hRowMem, hHeadMatch, hTailMatch⟩ := hCovers
            rw [hUpdatedRows] at hRowMem
            simp only [List.mem_append, List.mem_singleton] at hRowMem
            cases hRowMem with
            | inl oldMem =>
                left
                exact ⟨row, oldMem, hHeadMatch, hTailMatch⟩
            | inr newEq =>
                right
                subst newEq
                rw [hVecEq]
                refine ⟨by simpa [hTailVal] using congrArg Nat.succ hTailMatch.1, ?_⟩
                intro columnIndex patternId columnValue hGetPat hGetVal
                cases columnIndex with
                | zero =>
                    simp only [List.getElem?_cons_zero, Option.some.injEq] at hGetPat hGetVal
                    subst hGetPat; subst hGetVal
                    exact hHeadMatch
                | succ prevIndex =>
                    simp only [List.getElem?_cons_succ] at hGetPat hGetVal
                    exact hTailMatch.2 prevIndex patternId columnValue
                      (by simpa [hTailVal] using hGetPat) hGetVal

/-! ## Section 4: `plainly_covered_finite` Soundness

First-principles proof that whenever `plainly_covered_finite variantCount arms`
returns `ok true`, `FiniteArmsSound variantCount.val arms.val` holds: every
variant `0 ..< variantCount` is covered and every arm is reachable.
-/

theorem plainly_covered_finite_loop0_spec
    (variantCount : Std.Usize) (initialSeen : alloc.vec.Vec Bool) (startIndex : Std.Usize)
    (initLen : initialSeen.val.length = startIndex.val)
    (initAllFalse : ∀ (position : Nat), initialSeen.val[position]? = some true → False)
    (startLe : startIndex.val ≤ variantCount.val) :
    SucceedsWith (plainly_covered_finite_loop0 variantCount initialSeen startIndex)
      fun seenVec =>
        seenVec.val.length = variantCount.val ∧
        ∀ (position : Nat), seenVec.val[position]? = some true → False := by
  unfold plainly_covered_finite_loop0
  apply succeedsWith_loop_decr_nat
    (measure := fun state => variantCount.val - state.2.val)
    (invariant := fun state =>
      state.1.val.length = state.2.val ∧
      (∀ (position : Nat), state.1.val[position]? = some true → False) ∧
      state.2.val ≤ variantCount.val)
  · intro ⟨seenVec, initIndex⟩ ⟨hLen, hAllFalse, hLe⟩
    dsimp only at hLen hAllFalse hLe
    unfold plainly_covered_finite_loop0.body
    by_cases hLtNat : initIndex.val < variantCount.val
    · have hLt : initIndex < variantCount := hLtNat
      simp only [hLt, ↓reduceIte]
      apply succeedsWith_bind (vec_push_succeeds seenVec false)
      intro pushedSeen hPushed
      rw [saturating_add_usize_eq, bind_ok]
      apply succeedsWith_of_ok
      have hNotMax : initIndex.val < Usize.max := lt_of_lt_of_le hLtNat (usize_val_le_max variantCount)
      have hNextVal : (UScalar.saturating_add initIndex 1#usize).val = initIndex.val + 1 :=
        saturating_add_one_val initIndex hNotMax
      refine ⟨⟨?_, ?_, ?_⟩, ?_⟩
      · simp [hPushed, hLen, hNextVal]
      · intro position hTrue
        rw [hPushed] at hTrue
        by_cases hPosLt : position < seenVec.val.length
        · rw [List.getElem?_append_left hPosLt] at hTrue
          exact hAllFalse position hTrue
        · rw [List.getElem?_append_right (Nat.le_of_not_lt hPosLt)] at hTrue
          cases hDiff : position - seenVec.val.length with
          | zero => simp [hDiff] at hTrue
          | succ _ => simp [hDiff] at hTrue
      · rw [hNextVal]; omega
      · rw [hNextVal]; omega
    · have hNotLt : ¬ initIndex < variantCount := hLtNat
      simp only [hNotLt, ↓reduceIte]
      apply succeedsWith_of_ok
      have hEq : initIndex.val = variantCount.val := by omega
      exact ⟨by rw [hLen, hEq], hAllFalse⟩
  · exact ⟨initLen, initAllFalse, startLe⟩

/-- Count of `true` entries in a `List Bool`. -/
private def countTrue : List Bool → Nat
  | [] => 0
  | true :: rest => countTrue rest + 1
  | false :: rest => countTrue rest

private theorem countTrue_le_length (flags : List Bool) :
    countTrue flags ≤ flags.length := by
  induction flags with
  | nil => simp [countTrue]
  | cons flag rest inductiveHyp =>
      cases flag <;> simp [countTrue] <;> omega

private theorem exists_false_of_countTrue_lt_length (flags : List Bool)
    (strictlyLess : countTrue flags < flags.length) :
    ∃ (position : Nat), position < flags.length ∧ flags[position]? = some false := by
  induction flags with
  | nil => simp [countTrue] at strictlyLess
  | cons flag rest inductiveHyp =>
      cases flag with
      | false => exact ⟨0, by simp, rfl⟩
      | true =>
          simp only [countTrue, List.length_cons] at strictlyLess
          obtain ⟨position, hLt, hFalse⟩ := inductiveHyp (by omega)
          exact ⟨position + 1, by simp; omega, by simpa using hFalse⟩

private theorem all_true_of_countTrue_eq_length (flags : List Bool)
    (allMarked : countTrue flags = flags.length) :
    ∀ (position : Nat), position < flags.length → flags[position]? = some true := by
  induction flags with
  | nil => intro position hLt; simp at hLt
  | cons flag rest inductiveHyp =>
      intro position hLt
      cases flag with
      | false =>
          have hBound := countTrue_le_length rest
          simp only [countTrue, List.length_cons] at allMarked
          omega
      | true =>
          simp only [countTrue, List.length_cons] at allMarked
          cases position with
          | zero => rfl
          | succ prev =>
              exact inductiveHyp (by omega) prev (by simpa using hLt)

private theorem countTrue_set_false_to_true (flags : List Bool) (position : Nat)
    (wasFalse : flags[position]? = some false) :
    countTrue (flags.set position true) = countTrue flags + 1 := by
  induction flags generalizing position with
  | nil => simp at wasFalse
  | cons flag rest inductiveHyp =>
      cases position with
      | zero =>
          simp only [List.getElem?_cons_zero, Option.some.injEq] at wasFalse
          subst wasFalse
          simp [countTrue]
      | succ prev =>
          simp only [List.getElem?_cons_succ] at wasFalse
          cases flag <;> simp [countTrue, inductiveHyp prev wasFalse]

private theorem countTrue_all_false (flags : List Bool)
    (noTrue : ∀ (position : Nat), flags[position]? = some true → False) :
    countTrue flags = 0 := by
  induction flags with
  | nil => rfl
  | cons flag rest inductiveHyp =>
      cases flag with
      | true => exact False.elim (noTrue 0 rfl)
      | false =>
          simp only [countTrue]
          apply inductiveHyp
          intro position hTrue
          exact noTrue (position + 1) hTrue

theorem slice_get_mut_bool_spec (sliceValue : Slice Bool) (index : Std.Usize)
    (inBounds : index.val < sliceValue.val.length) :
    SucceedsWith
      (core.slice.Slice.get_mut (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Bool)
        sliceValue index)
      fun outcome =>
        outcome.1 = core.option.Option.Some (sliceValue.val[index.val]'inBounds) ∧
        ∀ (replacement : Bool),
          (outcome.2 (core.option.Option.Some replacement)).val =
            sliceValue.val.set index.val replacement := by
  refine ⟨fun outcome eqGetMut => ?_⟩
  simp only [core.slice.Slice.get_mut,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get_mut,
    rust_primitives.slice.slice_length, bind_ok] at eqGetMut
  have hLt : index < Slice.len sliceValue := by simpa [Slice.len] using inBounds
  have hGetElem : sliceValue[index]? = some (sliceValue.val[index.val]'inBounds) := by
    change sliceValue.val[index.val]? = some (sliceValue.val[index.val]'inBounds)
    exact List.getElem?_eq_getElem inBounds
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index_mut,
    Slice.index_mut_usize, Slice.index_usize] at eqGetMut
  rw [hGetElem] at eqGetMut
  dsimp only at eqGetMut
  simp only [bind_ok, bind_tc_ok] at eqGetMut
  have eqPair := ok_inj eqGetMut
  rw [← eqPair]
  refine ⟨rfl, ?_⟩
  intro replacement
  simp [Slice.set, Slice.setAtNat, Slice.from, Slice.val, Data.ListN.ListN.from_to_inverse]

/-- Loop invariant for `plainly_covered_finite_loop1` over processed prefix `0 ..< armIndex`. -/
private structure FiniteLoopInvariant
    (variantCount : Nat)
    (arms : List (core.option.Option Std.Usize))
    (seenFlags : List Bool)
    (seenCount : Nat)
    (caught : Bool)
    (valid : Bool)
    (armIndex : Nat) : Prop where
  indexBounded : armIndex ≤ arms.length
  seenLength : seenFlags.length = variantCount
  whenValid :
    valid = true →
    seenCount = countTrue seenFlags ∧
    (∀ (variant : Nat), variant < variantCount →
      (seenFlags[variant]? = some true ↔
        ∃ (earlierIndex : Nat) (tag : Std.Usize),
          earlierIndex < armIndex ∧
          arms[earlierIndex]? = some (core.option.Option.Some tag) ∧
          tag.val = variant)) ∧
    (caught = true ↔
      ∃ (wildcardIndex : Nat),
        wildcardIndex < armIndex ∧
        arms[wildcardIndex]? = some core.option.Option.None) ∧
    (∀ (earlierIndex : Nat) (tag : Std.Usize),
      earlierIndex < armIndex →
      arms[earlierIndex]? = some (core.option.Option.Some tag) →
      tag.val < variantCount) ∧
    (∀ (firstIndex secondIndex : Nat) (firstTag secondTag : Std.Usize),
      firstIndex < secondIndex →
      secondIndex < armIndex →
      arms[firstIndex]? = some (core.option.Option.Some firstTag) →
      arms[secondIndex]? = some (core.option.Option.Some secondTag) →
      firstTag.val ≠ secondTag.val) ∧
    (∀ (wildcardIndex laterIndex : Nat),
      wildcardIndex < laterIndex →
      laterIndex < armIndex →
      arms[wildcardIndex]? = some core.option.Option.None →
      False) ∧
    (∀ (wildcardIndex : Nat),
      wildcardIndex < armIndex →
      arms[wildcardIndex]? = some core.option.Option.None →
      ∃ (uncoveredVariant : Nat),
        uncoveredVariant < variantCount ∧
        ∀ (earlierIndex : Nat) (tag : Std.Usize),
          earlierIndex < wildcardIndex →
          arms[earlierIndex]? = some (core.option.Option.Some tag) →
          tag.val ≠ uncoveredVariant)

/-- Soundness of the finite-match fast path `plainly_covered_finite`. -/
theorem plainly_covered_finite_sound
    (variantCount : Std.Usize)
    (arms : Slice (core.option.Option Std.Usize)) :
    SucceedsWith (plainly_covered_finite variantCount arms) fun accepted =>
      accepted = true → FiniteArmsSound variantCount.val arms.val := by
  unfold plainly_covered_finite
  rw [vec_with_capacity_eq, bind_ok]
  apply succeedsWith_bind
    (plainly_covered_finite_loop0_spec variantCount (emptyVec Bool) 0#usize
      rfl
      (by intro position hTrue; change ([])[position]? = some true at hTrue; simp at hTrue)
      (Nat.zero_le _))
  intro initialSeen ⟨hInitLen, hInitFalse⟩
  have loopSpec :
      SucceedsWith
        (plainly_covered_finite_loop1 variantCount arms initialSeen 0#usize false true 0#usize)
        fun (finalSeenCount, finalCaught, finalValid) =>
          finalValid = true →
          (finalCaught = true ∨ finalSeenCount = variantCount) →
          FiniteArmsSound variantCount.val arms.val := by
    unfold plainly_covered_finite_loop1
    apply succeedsWith_loop_decr_nat
      (measure := fun state => arms.val.length - state.2.2.2.2.val + (if state.2.2.2.1 then 1 else 0))
      (invariant := fun state =>
        FiniteLoopInvariant variantCount.val arms.val (vecAsSlice state.1).val state.2.1.val
          state.2.2.1 state.2.2.2.1 state.2.2.2.2.val)
    · intro ⟨seenVec, seenCount, caught, valid, armIndex⟩ inv
      dsimp only at inv
      have hSeenLen : seenVec.val.length = variantCount.val := inv.seenLength
      unfold plainly_covered_finite_loop1.body
      cases valid with
      | false =>
          simp only [Bool.false_eq_true, ↓reduceIte]
          apply succeedsWith_of_ok
          intro hTrue
          cases hTrue
      | true =>
          simp only [↓reduceIte]
          apply succeedsWith_bind (slice_get_usize_spec arms armIndex)
          intro maybeArm hArmGet
          cases maybeArm with
          | none =>
              apply succeedsWith_of_ok
              intro _ hCovered
              have hDoneIndex : armIndex.val = arms.val.length := by
                have hGe : arms.val.length ≤ armIndex.val := List.getElem?_eq_none_iff.mp hArmGet
                have hLe : armIndex.val ≤ arms.val.length := inv.indexBounded
                omega
              obtain ⟨hCountEq, hSeenIff, hCaughtIff, hBounds, hNoDup, hNoAfter, hWildReach⟩ :=
                inv.whenValid rfl
              simp only [vecAsSlice_val] at hCountEq hSeenIff
              dsimp only at hArmGet
              refine
                { everyVariantCovered := ?_
                  allTagsInBounds := ?_
                  noDuplicateVariantArms := ?_
                  noArmAfterWildcard := ?_
                  wildcardIsReachable := ?_ }
              · intro targetVariant hTargetLt
                cases hCovered with
                | inl hCaughtTrue =>
                    right
                    obtain ⟨wildcardIndex, _, hWildAt⟩ := hCaughtIff.mp hCaughtTrue
                    exact ⟨wildcardIndex, hWildAt⟩
                | inr hCountAll =>
                    left
                    have hAllTrue := all_true_of_countTrue_eq_length seenVec.val (by
                      rw [← hCountEq, hSeenLen]
                      exact congrArg UScalar.val hCountAll)
                    have hMarked := hAllTrue targetVariant (by rw [hSeenLen]; exact hTargetLt)
                    obtain ⟨earlierIndex, tag, _, hArmAt, hTagEq⟩ :=
                      (hSeenIff targetVariant hTargetLt).mp hMarked
                    exact ⟨earlierIndex, tag, hArmAt, hTagEq⟩
              · intro queryIndex tag hAt
                have hLt : queryIndex < armIndex.val := by
                  rw [hDoneIndex]
                  exact index_lt_of_getElem?_eq_some hAt
                exact hBounds queryIndex tag hLt hAt
              · intro firstIndex secondIndex firstTag secondTag hLt hFirst hSecond
                have hSecondLt : secondIndex < armIndex.val := by
                  rw [hDoneIndex]
                  exact index_lt_of_getElem?_eq_some hSecond
                exact hNoDup firstIndex secondIndex firstTag secondTag hLt hSecondLt hFirst hSecond
              · intro wildcardIndex laterIndex hLt hWild
                by_cases hLaterLt : laterIndex < arms.val.length
                · exact False.elim (hNoAfter wildcardIndex laterIndex hLt (by rw [hDoneIndex]; exact hLaterLt) hWild)
                · exact List.getElem?_eq_none (Nat.le_of_not_lt hLaterLt)
              · intro wildcardIndex hWild
                have hLt : wildcardIndex < armIndex.val := by
                  rw [hDoneIndex]
                  exact index_lt_of_getElem?_eq_some hWild
                exact hWildReach wildcardIndex hLt hWild
          | some arm =>
              have hArmLt : armIndex.val < arms.val.length :=
                index_lt_of_getElem?_eq_some hArmGet
              have hNotMax : armIndex.val < Usize.max := lt_of_lt_of_le hArmLt arms.property
              have hNextIndex : (UScalar.saturating_add armIndex 1#usize).val = armIndex.val + 1 :=
                saturating_add_one_val armIndex hNotMax
              obtain ⟨hCountEq, hSeenIff, hCaughtIff, hBounds, hNoDup, hNoAfter, hWildReach⟩ :=
                inv.whenValid rfl
              simp only [vecAsSlice_val] at hCountEq hSeenIff
              dsimp only at hArmGet
              cases caught with
              | true =>
                  simp only [↓reduceIte, bind_ok, saturating_add_usize_eq]
                  apply succeedsWith_of_ok
                  refine ⟨?_, by simp [hNextIndex]; omega⟩
                  exact
                    { indexBounded := by dsimp only; rw [hNextIndex]; omega
                      seenLength := inv.seenLength
                      whenValid := fun hFalse => by cases hFalse }
              | false =>
                  simp only [Bool.false_eq_true, ↓reduceIte]
                  cases arm with
                  | none =>
                      by_cases hAllSeen : variantCount.val ≤ seenCount.val
                      · have hGeU : seenCount >= variantCount := hAllSeen
                        simp only [hGeU, ↓reduceIte, saturating_add_usize_eq, bind_ok]
                        apply succeedsWith_of_bind_ok
                        apply succeedsWith_of_ok
                        dsimp only
                        refine ⟨?_, by simp [hNextIndex]; omega⟩
                        exact
                          { indexBounded := by rw [hNextIndex]; omega
                            seenLength := inv.seenLength
                            whenValid := fun hFalse => by cases hFalse }
                      · have hNotGeU : ¬ (seenCount >= variantCount) := hAllSeen
                        simp only [hNotGeU, ↓reduceIte, saturating_add_usize_eq, bind_ok]
                        apply succeedsWith_of_bind_ok
                        apply succeedsWith_of_ok
                        dsimp only
                        have hCountLt : seenCount.val < variantCount.val := by omega
                        refine ⟨?_, by simp [hNextIndex]; omega⟩
                        refine
                          { indexBounded := by rw [hNextIndex]; omega
                            seenLength := inv.seenLength
                            whenValid := fun _ => ?_ }
                        rw [hNextIndex]
                        simp only [vecAsSlice_val]
                        refine ⟨hCountEq, ?_, ?_, ?_, ?_, ?_, ?_⟩
                        · intro variant hVarLt
                          rw [hSeenIff variant hVarLt]
                          constructor
                          · rintro ⟨earlierIndex, tag, hEarlier, hAt, hEq⟩
                            exact ⟨earlierIndex, tag, by omega, hAt, hEq⟩
                          · rintro ⟨earlierIndex, tag, hEarlier, hAt, hEq⟩
                            by_cases hEqIdx : earlierIndex = armIndex.val
                            · subst hEqIdx; rw [hArmGet] at hAt; cases hAt
                            · exact ⟨earlierIndex, tag, by omega, hAt, hEq⟩
                        · constructor
                          · intro _
                            exact ⟨armIndex.val, by omega, hArmGet⟩
                          · intro _; trivial
                        · intro earlierIndex tag hEarlier hAt
                          by_cases hEqIdx : earlierIndex = armIndex.val
                          · subst hEqIdx; rw [hArmGet] at hAt; cases hAt
                          · exact hBounds earlierIndex tag (by omega) hAt
                        · intro firstIndex secondIndex firstTag secondTag hLt hSecondLt hFirst hSecond
                          by_cases hEqIdx : secondIndex = armIndex.val
                          · subst hEqIdx; rw [hArmGet] at hSecond; cases hSecond
                          · exact hNoDup firstIndex secondIndex firstTag secondTag hLt (by omega)
                              hFirst hSecond
                        · intro wildcardIndex laterIndex hLt hLaterLt hWild
                          by_cases hWildEq : wildcardIndex = armIndex.val
                          · omega
                          · have hCaughtTrue : false = true :=
                              hCaughtIff.mpr ⟨wildcardIndex, by omega, hWild⟩
                            cases hCaughtTrue
                        · intro wildcardIndex hWildLt hWild
                          by_cases hWildEq : wildcardIndex = armIndex.val
                          · subst hWildEq
                            have hLtSeenLen : countTrue seenVec.val < seenVec.val.length := by
                              rw [hSeenLen, ← hCountEq]; exact hCountLt
                            obtain ⟨uncoveredVariant, hUncovLt, hUncovFalse⟩ :=
                              exists_false_of_countTrue_lt_length seenVec.val hLtSeenLen
                            refine ⟨uncoveredVariant, by rw [← hSeenLen]; exact hUncovLt, ?_⟩
                            intro earlierIndex tag hEarlier hAt hTagEq
                            have hMarked : seenVec.val[uncoveredVariant]? = some true :=
                              (hSeenIff uncoveredVariant (by rw [← hSeenLen]; exact hUncovLt)).mpr
                                ⟨earlierIndex, tag, hEarlier, hAt, hTagEq⟩
                            rw [hUncovFalse] at hMarked
                            cases hMarked
                          · exact hWildReach wildcardIndex (by omega) hWild
                  | some variantIndex =>
                      dsimp only
                      simp only [Std.bind_assoc, vec_deref_eq, bind_ok]
                      apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice seenVec) variantIndex)
                      intro maybeSeen hSeenGet
                      cases maybeSeen with
                      | none =>
                          simp only [saturating_add_usize_eq, bind_ok]
                          apply succeedsWith_of_bind_ok
                          apply succeedsWith_of_ok
                          dsimp only
                          refine ⟨?_, by simp [hNextIndex]; omega⟩
                          exact
                            { indexBounded := by rw [hNextIndex]; omega
                              seenLength := inv.seenLength
                              whenValid := fun hFalse => by cases hFalse }
                      | some alreadySeen =>
                          cases alreadySeen with
                          | true =>
                              simp only [↓reduceIte, saturating_add_usize_eq, bind_ok]
                              apply succeedsWith_of_bind_ok
                              apply succeedsWith_of_ok
                              dsimp only
                              refine ⟨?_, by simp [hNextIndex]; omega⟩
                              exact
                                { indexBounded := by rw [hNextIndex]; omega
                                  seenLength := inv.seenLength
                                  whenValid := fun hFalse => by cases hFalse }
                          | false =>
                              dsimp only at hSeenGet
                              simp only [vecAsSlice_val] at hSeenGet
                              simp only [Bool.false_eq_true, ↓reduceIte]
                              have hVarInBounds : variantIndex.val < seenVec.val.length :=
                                index_lt_of_getElem?_eq_some hSeenGet
                              have hVarLtCount : variantIndex.val < variantCount.val := by
                                rw [← hSeenLen]; exact hVarInBounds
                              have hInnerStep :
                                  SucceedsWith
                                    (Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefMutSlice.deref_mut seenVec)
                                      fun (s1, deref_mut_back) =>
                                      Std.bind (core.slice.Slice.get_mut (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Bool) s1 variantIndex)
                                        fun (o2, get_mut_back) =>
                                        Std.bind (match o2 with
                                          | none => ok (get_mut_back core.option.Option.None)
                                          | some _ => ok (get_mut_back (core.option.Option.Some true)))
                                          fun s2 =>
                                          Std.bind (core.num.Usize.saturating_add seenCount 1#usize)
                                            fun seen_count2 =>
                                            ok (deref_mut_back s2, seen_count2, true))
                                    fun updated =>
                                      (vecAsSlice updated.1).val = seenVec.val.set variantIndex.val true ∧
                                      updated.2.1 = UScalar.saturating_add seenCount 1#usize ∧
                                      updated.2.2 = true := by
                                rw [vec_deref_mut_eq]
                                apply succeedsWith_of_bind_ok
                                apply succeedsWith_bind (slice_get_mut_bool_spec (vecAsSlice seenVec) variantIndex hVarInBounds)
                                intro ⟨optFlag, writeBack⟩ ⟨hOptEq, hWriteBack⟩
                                dsimp only at hOptEq hWriteBack ⊢
                                rw [hOptEq]
                                simp only [saturating_add_usize_eq, bind_ok]
                                apply succeedsWith_of_ok
                                exact ⟨hWriteBack true, rfl, rfl⟩
                              apply succeedsWith_bind hInnerStep
                              intro ⟨nextSeenVec, nextSeenCount, nextValid⟩ ⟨hUpdatedList, hNextCountEq, hNextValidEq⟩
                              dsimp only at hUpdatedList hNextCountEq hNextValidEq
                              subst hNextCountEq
                              subst hNextValidEq
                              simp only [saturating_add_usize_eq, bind_ok]
                              apply succeedsWith_of_bind_ok
                              apply succeedsWith_of_ok
                              dsimp only
                              have hCountLtMax : seenCount.val < Usize.max := by
                                have hLeLen : countTrue seenVec.val < seenVec.val.length := by
                                  have hNew := countTrue_set_false_to_true seenVec.val
                                    variantIndex.val hSeenGet
                                  have hNewLe := countTrue_le_length (seenVec.val.set variantIndex.val true)
                                  simp only [List.length_set] at hNewLe
                                  omega
                                have hBound := seenVec.property
                                omega
                              have hNextSeenCount :
                                  (UScalar.saturating_add seenCount 1#usize).val = seenCount.val + 1 :=
                                saturating_add_one_val seenCount hCountLtMax
                              refine ⟨?_, by simp [hNextIndex]; omega⟩
                              refine
                                { indexBounded := by rw [hNextIndex]; omega
                                  seenLength := by rw [hUpdatedList, List.length_set, hSeenLen]
                                  whenValid := fun _ => ?_ }
                              rw [hNextIndex, hUpdatedList, hNextSeenCount]
                              refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
                              · rw [countTrue_set_false_to_true seenVec.val variantIndex.val hSeenGet,
                                  hCountEq]
                              · intro variant hVarLt
                                by_cases hEqVar : variant = variantIndex.val
                                · subst hEqVar
                                  simp only [List.getElem?_set_self hVarInBounds, true_iff]
                                  exact ⟨armIndex.val, variantIndex, by omega, hArmGet, rfl⟩
                                · rw [List.getElem?_set_ne (Ne.symm hEqVar), hSeenIff variant hVarLt]
                                  constructor
                                  · rintro ⟨earlierIndex, tag, hEarlier, hAt, hTagEq⟩
                                    exact ⟨earlierIndex, tag, by omega, hAt, hTagEq⟩
                                  · rintro ⟨earlierIndex, tag, hEarlier, hAt, hTagEq⟩
                                    by_cases hEqIdx : earlierIndex = armIndex.val
                                    · subst hEqIdx
                                      rw [hArmGet] at hAt
                                      cases hAt
                                      exact False.elim (hEqVar hTagEq.symm)
                                    · exact ⟨earlierIndex, tag, by omega, hAt, hTagEq⟩
                              · constructor
                                · intro hFalse; cases hFalse
                                · rintro ⟨wildcardIndex, hWildLt, hWild⟩
                                  by_cases hWildEq : wildcardIndex = armIndex.val
                                  · subst hWildEq; rw [hArmGet] at hWild; cases hWild
                                  · exact hCaughtIff.mpr ⟨wildcardIndex, by omega, hWild⟩
                              · intro earlierIndex tag hEarlier hAt
                                by_cases hEqIdx : earlierIndex = armIndex.val
                                · subst hEqIdx; rw [hArmGet] at hAt; cases hAt; exact hVarLtCount
                                · exact hBounds earlierIndex tag (by omega) hAt
                              · intro firstIndex secondIndex firstTag secondTag hLt hSecondLt hFirst hSecond
                                by_cases hEqIdx : secondIndex = armIndex.val
                                · subst hEqIdx
                                  rw [hArmGet] at hSecond
                                  cases hSecond
                                  intro hTagEq
                                  have hMarked : seenVec.val[variantIndex.val]? = some true :=
                                    (hSeenIff variantIndex.val hVarLtCount).mpr
                                      ⟨firstIndex, firstTag, by omega, hFirst, hTagEq⟩
                                  rw [hSeenGet] at hMarked
                                  cases hMarked
                                · exact hNoDup firstIndex secondIndex firstTag secondTag hLt
                                    (by omega) hFirst hSecond
                              · intro wildcardIndex laterIndex hLt hLaterLt hWild
                                have hCaughtTrue : false = true :=
                                  hCaughtIff.mpr ⟨wildcardIndex, by omega, hWild⟩
                                cases hCaughtTrue
                              · intro wildcardIndex hWildLt hWild
                                by_cases hWildEq : wildcardIndex = armIndex.val
                                · subst hWildEq; rw [hArmGet] at hWild; cases hWild
                                · exact hWildReach wildcardIndex (by omega) hWild
    · refine
        { indexBounded := Nat.zero_le _
          seenLength := hInitLen
          whenValid := fun _ => ?_ }
      refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
      · simpa using (countTrue_all_false initialSeen.val hInitFalse).symm
      · intro variant _
        constructor
        · intro hTrue; exact False.elim (hInitFalse variant hTrue)
        · rintro ⟨_, _, hLt, _, _⟩; exact False.elim (Nat.not_lt_zero _ hLt)
      · constructor
        · intro hFalse; cases hFalse
        · rintro ⟨_, hLt, _⟩; exact False.elim (Nat.not_lt_zero _ hLt)
      · intro _ _ hLt; exact False.elim (Nat.not_lt_zero _ hLt)
      · intro _ _ _ _ _ hLt; exact False.elim (Nat.not_lt_zero _ hLt)
      · intro _ _ _ hLt; exact False.elim (Nat.not_lt_zero _ hLt)
      · intro _ hLt; exact False.elim (Nat.not_lt_zero _ hLt)
  apply succeedsWith_bind loopSpec
  intro ⟨finalSeenCount, finalCaught, finalValid⟩ hLoop
  dsimp only at hLoop ⊢
  cases finalValid with
  | false =>
      apply succeedsWith_of_ok
      intro hFalse; cases hFalse
  | true =>
      cases finalCaught with
      | true =>
          apply succeedsWith_of_ok
          intro _
          exact hLoop rfl (Or.inl rfl)
      | false =>
          apply succeedsWith_of_ok
          intro hEqBool
          have hEqCount : finalSeenCount = variantCount := by
            simpa using hEqBool
          exact hLoop rfl (Or.inr hEqCount)

/-! ## Section 5: Matrix Operations (`specialize_matrix`, `default_matrix`, `single_column_matrix`)

We prove that specializing a matrix or taking its default matrix preserves the
width invariant and lifts coverage back to the original matrix.
-/

theorem push_wildcards_spec
    (initialVec : alloc.vec.Vec PatternId) (wildcardCount : Std.Usize) :
    SucceedsWith (push_wildcards initialVec wildcardCount) fun paddedVec =>
      paddedVec.val = initialVec.val ++ List.replicate wildcardCount.val PatternId.WILDCARD := by
  unfold push_wildcards push_wildcards_loop
  apply succeedsWith_loop_decr_nat
    (measure := fun state => wildcardCount.val - state.2.val)
    (invariant := fun state =>
      state.2.val ≤ wildcardCount.val ∧
      state.1.val = initialVec.val ++ List.replicate state.2.val PatternId.WILDCARD)
  · intro ⟨currentVec, index⟩ ⟨hLe, hEq⟩
    dsimp only at hLe hEq
    unfold push_wildcards_loop.body
    by_cases hLtNat : index.val < wildcardCount.val
    · have hLt : index < wildcardCount := hLtNat
      simp only [hLt, ↓reduceIte]
      apply succeedsWith_bind (vec_push_succeeds currentVec PatternId.WILDCARD)
      intro nextVec hNextVec
      rw [saturating_add_usize_eq, bind_ok]
      apply succeedsWith_of_ok
      have hNotMax : index.val < Usize.max := lt_of_lt_of_le hLtNat (usize_val_le_max wildcardCount)
      have hNextIdx : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
        saturating_add_one_val index hNotMax
      refine ⟨⟨by rw [hNextIdx]; omega, ?_⟩, by rw [hNextIdx]; omega⟩
      rw [hNextVec, hEq, hNextIdx, List.replicate_succ', List.append_assoc]
    · have hNotLt : ¬ index < wildcardCount := hLtNat
      simp only [hNotLt, ↓reduceIte]
      apply succeedsWith_of_ok
      have hDone : index.val = wildcardCount.val := by omega
      dsimp only
      rw [hEq, hDone]
  · exact ⟨Nat.zero_le _, by simp⟩

theorem pattern_at_or_wildcard_spec (subpatterns : Slice PatternId) (fieldIndex : Std.Usize) :
    SucceedsWith (pattern_at_or_wildcard subpatterns fieldIndex) fun chosenPattern =>
      chosenPattern = subpatternAtOrWildcard subpatterns.val fieldIndex.val := by
  unfold pattern_at_or_wildcard
  apply succeedsWith_bind (slice_get_usize_spec subpatterns fieldIndex)
  intro maybePattern hGet
  cases maybePattern with
  | some patternId =>
      apply succeedsWith_of_ok
      simp [subpatternAtOrWildcard, hGet]
  | none =>
      apply succeedsWith_of_ok
      simp [subpatternAtOrWildcard, hGet]

theorem push_padded_subpatterns_spec
    (initialVec : alloc.vec.Vec PatternId)
    (subpatterns : Slice PatternId)
    (arity : Std.Usize) :
    SucceedsWith (push_padded_subpatterns initialVec subpatterns arity) fun paddedVec =>
      paddedVec.val =
        initialVec.val ++
          List.ofFn (fun (fieldIndex : Fin arity.val) =>
            subpatternAtOrWildcard subpatterns.val fieldIndex.val) := by
  unfold push_padded_subpatterns push_padded_subpatterns_loop
  apply succeedsWith_loop_decr_nat
    (measure := fun state => arity.val - state.2.val)
    (invariant := fun state =>
      state.2.val ≤ arity.val ∧
      state.1.val =
        initialVec.val ++
          List.ofFn (fun (fieldIndex : Fin state.2.val) =>
            subpatternAtOrWildcard subpatterns.val fieldIndex.val))
  · intro ⟨currentVec, fieldIndex⟩ ⟨hLe, hEq⟩
    dsimp only at hLe hEq
    unfold push_padded_subpatterns_loop.body
    by_cases hLtNat : fieldIndex.val < arity.val
    · have hLt : fieldIndex < arity := hLtNat
      simp only [hLt, ↓reduceIte]
      apply succeedsWith_bind (pattern_at_or_wildcard_spec subpatterns fieldIndex)
      intro chosenPattern hChosen
      apply succeedsWith_bind (vec_push_succeeds currentVec chosenPattern)
      intro nextVec hNextVec
      rw [saturating_add_usize_eq, bind_ok]
      apply succeedsWith_of_ok
      have hNotMax : fieldIndex.val < Usize.max := lt_of_lt_of_le hLtNat (usize_val_le_max arity)
      have hNextIdx : (UScalar.saturating_add fieldIndex 1#usize).val = fieldIndex.val + 1 :=
        saturating_add_one_val fieldIndex hNotMax
      refine ⟨⟨by rw [hNextIdx]; omega, ?_⟩, by rw [hNextIdx]; omega⟩
      dsimp only
      rw [hNextVec, hEq, hChosen, hNextIdx, List.ofFn_succ', List.concat_eq_append, List.append_assoc]
      rfl
    · have hNotLt : ¬ fieldIndex < arity := hLtNat
      simp only [hNotLt, ↓reduceIte]
      apply succeedsWith_of_ok
      have hDone : fieldIndex.val = arity.val := by omega
      dsimp only
      rw [hEq, hDone]
  · exact ⟨Nat.zero_le _, by simp⟩

/-- Helper lemma: splitting a `PatternListMatches` on `leftPatterns ++ rightPatterns`
    against `leftValues ++ rightValues` when `leftPatterns.length = leftValues.length`. -/
private theorem patternListMatches_append_split
    {patternPool : PatternPool}
    {leftPatterns rightPatterns : List PatternId}
    {leftValues rightValues : List RuntimeValue}
    (leftLenEq : leftPatterns.length = leftValues.length)
    (combinedMatches :
      PatternListMatches patternPool (leftPatterns ++ rightPatterns) (leftValues ++ rightValues)) :
    PatternListMatches patternPool leftPatterns leftValues ∧
    PatternListMatches patternPool rightPatterns rightValues := by
  obtain ⟨hTotalLen, hPointwise⟩ := combinedMatches
  simp only [List.length_append] at hTotalLen
  refine ⟨⟨leftLenEq, ?_⟩, ⟨by omega, ?_⟩⟩
  · intro columnIndex patternId columnValue hGetPat hGetVal
    have hPatLt : columnIndex < leftPatterns.length := index_lt_of_getElem?_eq_some hGetPat
    have hValLt : columnIndex < leftValues.length := by omega
    exact hPointwise columnIndex patternId columnValue
      (by rw [List.getElem?_append_left hPatLt]; exact hGetPat)
      (by rw [List.getElem?_append_left hValLt]; exact hGetVal)
  · intro columnIndex patternId columnValue hGetPat hGetVal
    exact hPointwise (leftPatterns.length + columnIndex) patternId columnValue
      (by rw [List.getElem?_append_right (Nat.le_add_right _ _)]; simpa using hGetPat)
      (by rw [leftLenEq, List.getElem?_append_right (Nat.le_add_right _ _)]; simpa using hGetVal)

/-- Soundness of `specialize_row` proved by strong induction on `head.val`
    (guaranteed strictly decreasing for `Or` children by `WellFormedPool`). -/
theorem specialize_row_sound
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (targetConstructor : Constructor)
    (arity : Std.Usize)
    (fieldValues : List RuntimeValue)
    (arityMatchesFields : fieldValues.length = arity.val)
    (headPattern : PatternId)
    (tailPatterns : Slice PatternId)
    (accumulator : PatternMatrix)
    (accWidthOk : MatrixHasWidth accumulator (arity.val + tailPatterns.val.length)) :
    SucceedsWith
      (specialize_row patternPool headPattern tailPatterns targetConstructor arity accumulator)
      fun updatedMatrix =>
        MatrixHasWidth updatedMatrix (arity.val + tailPatterns.val.length) ∧
        ∀ (restValues : List RuntimeValue),
          MatrixCovers patternPool updatedMatrix (fieldValues ++ restValues) →
          MatrixCovers patternPool accumulator (fieldValues ++ restValues) ∨
          (PatternMatches patternPool headPattern
              (RuntimeValue.constructed targetConstructor fieldValues) ∧
            PatternListMatches patternPool tailPatterns.val restValues) := by
  suffices ∀ (bound : Nat) (headPattern : PatternId) (accumulator : PatternMatrix),
      headPattern.val = bound →
      MatrixHasWidth accumulator (arity.val + tailPatterns.val.length) →
      SucceedsWith
        (specialize_row patternPool headPattern tailPatterns targetConstructor arity accumulator)
        fun updatedMatrix =>
          MatrixHasWidth updatedMatrix (arity.val + tailPatterns.val.length) ∧
          ∀ (restValues : List RuntimeValue),
            MatrixCovers patternPool updatedMatrix (fieldValues ++ restValues) →
            MatrixCovers patternPool accumulator (fieldValues ++ restValues) ∨
            (PatternMatches patternPool headPattern
                (RuntimeValue.constructed targetConstructor fieldValues) ∧
              PatternListMatches patternPool tailPatterns.val restValues) by
    exact this headPattern.val headPattern accumulator rfl accWidthOk
  intro bound
  induction bound using Nat.strong_induction_on with
  | _ bound inductiveHyp =>
      intro headPattern accumulator eqBound hAccWidth
      rw [specialize_row]
      apply succeedsWith_bind (patternPool_node_spec patternPool headPattern)
      intro headNode hNodeEq
      cases headNode with
      | Wildcard =>
          simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
            saturating_add_usize_eq, vec_with_capacity_eq, bind_ok]
          apply succeedsWith_bind (push_wildcards_spec (emptyVec PatternId) arity)
          intro paddedVec hPadded
          apply succeedsWith_bind (vec_extend_from_slice_patternId_succeeds paddedVec tailPatterns)
          intro rowVec hRowVec
          have hRowVal :
              rowVec.val = List.replicate arity.val PatternId.WILDCARD ++ tailPatterns.val := by
            simp [hRowVec, hPadded]
          have hRowLen : rowVec.val.length = arity.val + tailPatterns.val.length := by
            simp [hRowVal]
          apply succeedsWith_mono
            (patternMatrix_push_patterns_spec patternPool accumulator rowVec
              (arity.val + tailPatterns.val.length) hAccWidth hRowLen)
          intro updatedMatrix ⟨hUpdWidth, hUpdCovers⟩
          refine ⟨hUpdWidth, ?_⟩
          intro restValues hCov
          cases hUpdCovers (fieldValues ++ restValues) hCov with
          | inl oldCov => exact Or.inl oldCov
          | inr rowMatches =>
              right
              rw [hRowVal] at rowMatches
              have ⟨_, hTailMatch⟩ :=
                patternListMatches_append_split (by simp [arityMatchesFields]) rowMatches
              exact ⟨PatternMatches.wildcard headPattern _ hNodeEq.symm, hTailMatch⟩
      | Constructor patternCtor subpatterns =>
          apply succeedsWith_bind (constructor_eq_spec patternCtor targetConstructor)
          intro ctorsEqual hCtorsEqual
          cases ctorsEqual with
          | false =>
              simp only [Bool.false_eq_true, ↓reduceIte]
              apply succeedsWith_of_ok
              exact ⟨hAccWidth, fun _ hCov => Or.inl hCov⟩
          | true =>
              simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length,
                saturating_add_usize_eq, vec_with_capacity_eq, vec_deref_eq, bind_ok]
              have hCtorEq : patternCtor = targetConstructor := hCtorsEqual rfl
              subst hCtorEq
              apply succeedsWith_bind (push_padded_subpatterns_spec (emptyVec PatternId) (vecAsSlice subpatterns) arity)
              intro paddedVec hPadded
              apply succeedsWith_bind (vec_extend_from_slice_patternId_succeeds paddedVec tailPatterns)
              intro rowVec hRowVec
              have hRowVal :
                  rowVec.val =
                    List.ofFn (fun (fieldIndex : Fin arity.val) =>
                      subpatternAtOrWildcard subpatterns.val fieldIndex.val) ++ tailPatterns.val := by
                simp [hRowVec, hPadded, vecAsSlice_val]
              have hRowLen : rowVec.val.length = arity.val + tailPatterns.val.length := by
                simp [hRowVal]
              apply succeedsWith_mono
                (patternMatrix_push_patterns_spec patternPool accumulator rowVec
                  (arity.val + tailPatterns.val.length) hAccWidth hRowLen)
              intro updatedMatrix ⟨hUpdWidth, hUpdCovers⟩
              refine ⟨hUpdWidth, ?_⟩
              intro restValues hCov
              cases hUpdCovers (fieldValues ++ restValues) hCov with
              | inl oldCov => exact Or.inl oldCov
              | inr rowMatches =>
                  right
                  rw [hRowVal] at rowMatches
                  have ⟨hFieldsMatch, hTailMatch⟩ :=
                    patternListMatches_append_split (by simp [arityMatchesFields]) rowMatches
                  refine ⟨PatternMatches.constructor headPattern patternCtor subpatterns
                    fieldValues hNodeEq.symm ?_, hTailMatch⟩
                  intro fieldIndex fieldValue hGetField
                  have hFieldLt : fieldIndex < arity.val := by
                    rw [← arityMatchesFields]
                    exact index_lt_of_getElem?_eq_some hGetField
                  exact hFieldsMatch.2 fieldIndex
                    (subpatternAtOrWildcard subpatterns.val fieldIndex) fieldValue
                    (by simp [hFieldLt]) hGetField
      | Or alternatives =>
          dsimp only
          rw [vec_deref_eq, bind_ok]
          have hStoredSome : patternPool.nodes.val[headPattern.val]? = some (PatternNode.Or alternatives) := by
            unfold lookupPatternNode at hNodeEq
            cases hOpt : patternPool.nodes.val[headPattern.val]? with
            | none => rw [hOpt] at hNodeEq; cases hNodeEq
            | some stored => rw [hOpt] at hNodeEq; cases hNodeEq; rfl
          have hAltSmaller : ∀ (altId : PatternId), altId ∈ alternatives.val → altId.val < bound := by
            intro altId hMem
            rw [← eqBound]
            exact poolWellFormed.childrenStrictlySmaller headPattern.val
              (PatternNode.Or alternatives) hStoredSome altId hMem
          suffices ∀ (remaining : Nat) (index : Std.Usize) (currentAcc : PatternMatrix),
              alternatives.val.length - index.val = remaining →
              MatrixHasWidth currentAcc (arity.val + tailPatterns.val.length) →
              SucceedsWith
                (specialize_row_slice patternPool (vecAsSlice alternatives) index tailPatterns targetConstructor arity currentAcc)
                fun updatedMatrix =>
                  MatrixHasWidth updatedMatrix (arity.val + tailPatterns.val.length) ∧
                  ∀ (restValues : List RuntimeValue),
                    MatrixCovers patternPool updatedMatrix (fieldValues ++ restValues) →
                    MatrixCovers patternPool currentAcc (fieldValues ++ restValues) ∨
                    (PatternMatches patternPool headPattern
                        (RuntimeValue.constructed targetConstructor fieldValues) ∧
                      PatternListMatches patternPool tailPatterns.val restValues) by
            exact this (alternatives.val.length - (0#usize).val) 0#usize accumulator rfl hAccWidth
          intro remaining
          induction remaining with
          | zero =>
              intro index currentAcc hRem hCurrWidth
              rw [specialize_row_slice]
              apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice alternatives) index)
              intro maybeAlt hGetAlt
              cases maybeAlt with
              | none =>
                  apply succeedsWith_of_ok
                  exact ⟨hCurrWidth, fun _ hCov => Or.inl hCov⟩
              | some altId =>
                  have hLt : index.val < alternatives.val.length :=
                    index_lt_of_getElem?_eq_some hGetAlt
                  omega
          | succ prevRemaining sliceIH =>
              intro index currentAcc hRem hCurrWidth
              rw [specialize_row_slice]
              apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice alternatives) index)
              intro maybeAlt hGetAlt
              cases maybeAlt with
              | none =>
                  apply succeedsWith_of_ok
                  exact ⟨hCurrWidth, fun _ hCov => Or.inl hCov⟩
              | some altId =>
                  have hAltMem : altId ∈ alternatives.val := List.mem_of_getElem? hGetAlt
                  have hIdxLt : index.val < alternatives.val.length :=
                    index_lt_of_getElem?_eq_some hGetAlt
                  have hNotMax : index.val < Usize.max := lt_of_lt_of_le hIdxLt alternatives.property
                  have hNextIdx : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
                    saturating_add_one_val index hNotMax
                  apply succeedsWith_bind
                    (inductiveHyp altId.val (hAltSmaller altId hAltMem) altId currentAcc rfl hCurrWidth)
                  intro midAcc ⟨hMidWidth, hMidCovers⟩
                  rw [saturating_add_usize_eq, bind_ok]
                  apply succeedsWith_mono
                    (sliceIH (UScalar.saturating_add index 1#usize) midAcc (by omega) hMidWidth)
                  intro finalMatrix ⟨hFinalWidth, hFinalCovers⟩
                  refine ⟨hFinalWidth, ?_⟩
                  intro restValues hCov
                  cases hFinalCovers restValues hCov with
                  | inr hHeadMatches => exact Or.inr hHeadMatches
                  | inl hMidCov =>
                      cases hMidCovers restValues hMidCov with
                      | inl hOldCov => exact Or.inl hOldCov
                      | inr hPair =>
                          rcases hPair with ⟨hAltMatch, hTailMatch⟩
                          exact Or.inr ⟨PatternMatches.orAlternative headPattern alternatives
                            altId _ hNodeEq.symm hAltMem hAltMatch, hTailMatch⟩

/-- Soundness of `specialize_matrix`. -/
theorem specialize_matrix_sound
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (patternMatrix : PatternMatrix)
    (restWidth : Nat)
    (matrixWidthOk : MatrixHasWidth patternMatrix (restWidth + 1))
    (targetConstructor : Constructor)
    (arity : Std.Usize)
    (fieldValues : List RuntimeValue)
    (arityMatchesFields : fieldValues.length = arity.val) :
    SucceedsWith (specialize_matrix patternPool patternMatrix targetConstructor arity)
      fun specializedMatrix =>
        MatrixHasWidth specializedMatrix (arity.val + restWidth) ∧
        ∀ (restValues : List RuntimeValue),
          MatrixCovers patternPool specializedMatrix (fieldValues ++ restValues) →
          MatrixCovers patternPool patternMatrix
            (RuntimeValue.constructed targetConstructor fieldValues :: restValues) := by
  unfold specialize_matrix
  apply succeedsWith_bind (patternMatrix_empty_hasWidth (arity.val + restWidth))
  intro emptyAcc ⟨hEmptyWidth, hEmptyRows, hEmptyBare⟩
  unfold specialize_matrix_loop
  apply succeedsWith_loop_decr_nat
    (measure := fun state => (vecAsSlice patternMatrix.rows).val.length - state.2.val)
    (invariant := fun state =>
      MatrixHasWidth state.1 (arity.val + restWidth) ∧
      ∀ (restValues : List RuntimeValue),
        MatrixCovers patternPool state.1 (fieldValues ++ restValues) →
        MatrixCovers patternPool patternMatrix
          (RuntimeValue.constructed targetConstructor fieldValues :: restValues))
  · intro ⟨currentAcc, rowIndex⟩ ⟨hCurrWidth, hCurrSound⟩
    unfold specialize_matrix_loop.body
    dsimp only
    rw [vec_deref_eq, bind_ok]
    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice patternMatrix.rows) rowIndex)
    intro maybeRow hGetRow
    cases maybeRow with
    | none =>
        apply succeedsWith_of_ok
        exact ⟨hCurrWidth, hCurrSound⟩
    | some row =>
        change SucceedsWith (Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref row.tail) _) _
        rw [vec_deref_eq, bind_ok]
        have hRowMem : row ∈ patternMatrix.rows.val := List.mem_of_getElem? hGetRow
        have hRowTailLen : row.tail.val.length = restWidth := matrixWidthOk.2 row hRowMem
        have hIdxLt : rowIndex.val < patternMatrix.rows.val.length :=
          index_lt_of_getElem?_eq_some hGetRow
        have hNotMax : rowIndex.val < Usize.max := lt_of_lt_of_le hIdxLt patternMatrix.rows.property
        have hNextIdx : (UScalar.saturating_add rowIndex 1#usize).val = rowIndex.val + 1 :=
          saturating_add_one_val rowIndex hNotMax
        apply succeedsWith_bind
          (specialize_row_sound patternPool poolWellFormed targetConstructor arity
            fieldValues arityMatchesFields row.head (vecAsSlice row.tail) currentAcc
            (by rw [vecAsSlice_val, hRowTailLen]; exact hCurrWidth))
        intro nextAcc ⟨hNextWidth, hNextCovers⟩
        rw [saturating_add_usize_eq, bind_ok]
        apply succeedsWith_of_ok
        refine ⟨⟨by rw [← hRowTailLen, ← vecAsSlice_val]; exact hNextWidth, ?_⟩, by simp only [vecAsSlice_val, hNextIdx]; omega⟩
        intro restValues hCov
        cases hNextCovers restValues hCov with
        | inl hOldCov => exact hCurrSound restValues hOldCov
        | inr hPair =>
            rcases hPair with ⟨hHeadMatch, hTailMatch⟩
            exact ⟨row, hRowMem, hHeadMatch, hTailMatch⟩
  · refine ⟨hEmptyWidth, ?_⟩
    intro restValues hCov
    cases hAppend : fieldValues ++ restValues with
    | nil =>
        rw [hAppend] at hCov
        change 0 < emptyAcc.bare_rows.val at hCov
        omega
    | cons _ _ =>
        rw [hAppend] at hCov
        obtain ⟨row, hMem, _, _⟩ := hCov
        rw [hEmptyRows] at hMem
        cases hMem

/-- Soundness of `default_row`. -/
theorem default_row_sound
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (headPattern : PatternId)
    (tailPatterns : Slice PatternId)
    (accumulator : PatternMatrix)
    (accWidthOk : MatrixHasWidth accumulator tailPatterns.val.length) :
    SucceedsWith (default_row patternPool headPattern tailPatterns accumulator) fun updatedMatrix =>
      MatrixHasWidth updatedMatrix tailPatterns.val.length ∧
      ∀ (headValue : RuntimeValue) (restValues : List RuntimeValue),
        MatrixCovers patternPool updatedMatrix restValues →
        MatrixCovers patternPool accumulator restValues ∨
        (PatternMatches patternPool headPattern headValue ∧
          PatternListMatches patternPool tailPatterns.val restValues) := by
  suffices ∀ (bound : Nat) (headPattern : PatternId) (accumulator : PatternMatrix),
      headPattern.val = bound →
      MatrixHasWidth accumulator tailPatterns.val.length →
      SucceedsWith (default_row patternPool headPattern tailPatterns accumulator) fun updatedMatrix =>
        MatrixHasWidth updatedMatrix tailPatterns.val.length ∧
        ∀ (headValue : RuntimeValue) (restValues : List RuntimeValue),
          MatrixCovers patternPool updatedMatrix restValues →
          MatrixCovers patternPool accumulator restValues ∨
          (PatternMatches patternPool headPattern headValue ∧
            PatternListMatches patternPool tailPatterns.val restValues) by
    exact this headPattern.val headPattern accumulator rfl accWidthOk
  intro bound
  induction bound using Nat.strong_induction_on with
  | _ bound inductiveHyp =>
      intro headPattern accumulator eqBound hAccWidth
      rw [default_row]
      apply succeedsWith_bind (patternPool_node_spec patternPool headPattern)
      intro headNode hNodeEq
      cases headNode with
      | Wildcard =>
          simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
            vec_with_capacity_eq, bind_ok]
          apply succeedsWith_bind
            (vec_extend_from_slice_patternId_succeeds (emptyVec PatternId) tailPatterns)
          intro rowVec hRowVec
          have hRowVal : rowVec.val = tailPatterns.val := by
            simp [hRowVec]
          apply succeedsWith_mono
            (patternMatrix_push_patterns_spec patternPool accumulator rowVec tailPatterns.val.length
              hAccWidth (by rw [hRowVal]))
          intro updatedMatrix ⟨hUpdWidth, hUpdCovers⟩
          refine ⟨hUpdWidth, ?_⟩
          intro headValue restValues hCov
          cases hUpdCovers restValues hCov with
          | inl oldCov => exact Or.inl oldCov
          | inr rowMatches =>
              rw [hRowVal] at rowMatches
              exact Or.inr ⟨PatternMatches.wildcard headPattern headValue hNodeEq.symm, rowMatches⟩
      | Constructor _ _ =>
          apply succeedsWith_of_ok
          exact ⟨hAccWidth, fun _ _ hCov => Or.inl hCov⟩
      | Or alternatives =>
          dsimp only
          rw [vec_deref_eq, bind_ok]
          have hStoredSome : patternPool.nodes.val[headPattern.val]? = some (PatternNode.Or alternatives) := by
            unfold lookupPatternNode at hNodeEq
            cases hOpt : patternPool.nodes.val[headPattern.val]? with
            | none => rw [hOpt] at hNodeEq; cases hNodeEq
            | some stored => rw [hOpt] at hNodeEq; cases hNodeEq; rfl
          have hAltSmaller : ∀ (altId : PatternId), altId ∈ alternatives.val → altId.val < bound := by
            intro altId hMem
            rw [← eqBound]
            exact poolWellFormed.childrenStrictlySmaller headPattern.val
              (PatternNode.Or alternatives) hStoredSome altId hMem
          suffices ∀ (remaining : Nat) (index : Std.Usize) (currentAcc : PatternMatrix),
              alternatives.val.length - index.val = remaining →
              MatrixHasWidth currentAcc tailPatterns.val.length →
              SucceedsWith (default_row_slice patternPool (vecAsSlice alternatives) index tailPatterns currentAcc)
                fun updatedMatrix =>
                  MatrixHasWidth updatedMatrix tailPatterns.val.length ∧
                  ∀ (headValue : RuntimeValue) (restValues : List RuntimeValue),
                    MatrixCovers patternPool updatedMatrix restValues →
                    MatrixCovers patternPool currentAcc restValues ∨
                    (PatternMatches patternPool headPattern headValue ∧
                      PatternListMatches patternPool tailPatterns.val restValues) by
            exact this (alternatives.val.length - (0#usize).val) 0#usize accumulator rfl hAccWidth
          intro remaining
          induction remaining with
          | zero =>
              intro index currentAcc hRem hCurrWidth
              rw [default_row_slice]
              apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice alternatives) index)
              intro maybeAlt hGetAlt
              cases maybeAlt with
              | none =>
                  apply succeedsWith_of_ok
                  exact ⟨hCurrWidth, fun _ _ hCov => Or.inl hCov⟩
              | some _ =>
                  have hLt : index.val < alternatives.val.length :=
                    index_lt_of_getElem?_eq_some hGetAlt
                  omega
          | succ prevRemaining sliceIH =>
              intro index currentAcc hRem hCurrWidth
              rw [default_row_slice]
              apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice alternatives) index)
              intro maybeAlt hGetAlt
              cases maybeAlt with
              | none =>
                  apply succeedsWith_of_ok
                  exact ⟨hCurrWidth, fun _ _ hCov => Or.inl hCov⟩
              | some altId =>
                  have hAltMem : altId ∈ alternatives.val := List.mem_of_getElem? hGetAlt
                  have hIdxLt : index.val < alternatives.val.length :=
                    index_lt_of_getElem?_eq_some hGetAlt
                  have hNotMax : index.val < Usize.max := lt_of_lt_of_le hIdxLt alternatives.property
                  have hNextIdx : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
                    saturating_add_one_val index hNotMax
                  apply succeedsWith_bind
                    (inductiveHyp altId.val (hAltSmaller altId hAltMem) altId currentAcc rfl hCurrWidth)
                  intro midAcc ⟨hMidWidth, hMidCovers⟩
                  rw [saturating_add_usize_eq, bind_ok]
                  apply succeedsWith_mono
                    (sliceIH (UScalar.saturating_add index 1#usize) midAcc (by omega) hMidWidth)
                  intro finalMatrix ⟨hFinalWidth, hFinalCovers⟩
                  refine ⟨hFinalWidth, ?_⟩
                  intro headValue restValues hCov
                  cases hFinalCovers headValue restValues hCov with
                  | inr hHeadMatches => exact Or.inr hHeadMatches
                  | inl hMidCov =>
                      cases hMidCovers headValue restValues hMidCov with
                      | inl hOldCov => exact Or.inl hOldCov
                      | inr hPair =>
                          rcases hPair with ⟨hAltMatch, hTailMatch⟩
                          exact Or.inr ⟨PatternMatches.orAlternative headPattern alternatives
                            altId headValue hNodeEq.symm hAltMem hAltMatch, hTailMatch⟩

/-- Soundness of `default_matrix`. -/
theorem default_matrix_sound
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (patternMatrix : PatternMatrix)
    (restWidth : Nat)
    (matrixWidthOk : MatrixHasWidth patternMatrix (restWidth + 1)) :
    SucceedsWith (default_matrix patternPool patternMatrix) fun defMatrix =>
      MatrixHasWidth defMatrix restWidth ∧
      ∀ (headValue : RuntimeValue) (restValues : List RuntimeValue),
        MatrixCovers patternPool defMatrix restValues →
        MatrixCovers patternPool patternMatrix (headValue :: restValues) := by
  unfold default_matrix
  apply succeedsWith_bind (patternMatrix_empty_hasWidth restWidth)
  intro emptyAcc ⟨hEmptyWidth, hEmptyRows, hEmptyBare⟩
  unfold default_matrix_loop
  apply succeedsWith_loop_decr_nat
    (measure := fun state => (vecAsSlice patternMatrix.rows).val.length - state.2.val)
    (invariant := fun state =>
      MatrixHasWidth state.1 restWidth ∧
      ∀ (headValue : RuntimeValue) (restValues : List RuntimeValue),
        MatrixCovers patternPool state.1 restValues →
        MatrixCovers patternPool patternMatrix (headValue :: restValues))
  · intro ⟨currentAcc, rowIndex⟩ ⟨hCurrWidth, hCurrSound⟩
    unfold default_matrix_loop.body
    dsimp only
    rw [vec_deref_eq, bind_ok]
    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice patternMatrix.rows) rowIndex)
    intro maybeRow hGetRow
    cases maybeRow with
    | none =>
        apply succeedsWith_of_ok
        exact ⟨hCurrWidth, hCurrSound⟩
    | some row =>
        change SucceedsWith (Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref row.tail) _) _
        rw [vec_deref_eq, bind_ok]
        have hRowMem : row ∈ patternMatrix.rows.val := List.mem_of_getElem? hGetRow
        have hRowTailLen : row.tail.val.length = restWidth := matrixWidthOk.2 row hRowMem
        have hIdxLt : rowIndex.val < patternMatrix.rows.val.length :=
          index_lt_of_getElem?_eq_some hGetRow
        have hNotMax : rowIndex.val < Usize.max := lt_of_lt_of_le hIdxLt patternMatrix.rows.property
        have hNextIdx : (UScalar.saturating_add rowIndex 1#usize).val = rowIndex.val + 1 :=
          saturating_add_one_val rowIndex hNotMax
        apply succeedsWith_bind
          (default_row_sound patternPool poolWellFormed row.head (vecAsSlice row.tail) currentAcc
            (by rw [vecAsSlice_val, hRowTailLen]; exact hCurrWidth))
        intro nextAcc ⟨hNextWidth, hNextCovers⟩
        rw [saturating_add_usize_eq, bind_ok]
        apply succeedsWith_of_ok
        refine ⟨⟨by rw [← hRowTailLen, ← vecAsSlice_val]; exact hNextWidth, ?_⟩, by simp only [vecAsSlice_val, hNextIdx]; omega⟩
        intro headValue restValues hCov
        cases hNextCovers headValue restValues hCov with
        | inl hOldCov => exact hCurrSound headValue restValues hOldCov
        | inr hPair =>
            rcases hPair with ⟨hHeadMatch, hTailMatch⟩
            exact ⟨row, hRowMem, hHeadMatch, hTailMatch⟩
  · refine ⟨hEmptyWidth, ?_⟩
    intro headValue restValues hCov
    cases restValues with
    | nil =>
        change 0 < emptyAcc.bare_rows.val at hCov
        omega
    | cons _ _ =>
        obtain ⟨row, hMem, _, _⟩ := hCov
        rw [hEmptyRows] at hMem
        cases hMem

/-- `single_column_matrix` builds a width-1 matrix whose rows correspond
    exactly to `armPatterns`. -/
theorem single_column_matrix_spec (armPatterns : Slice PatternId) :
    SucceedsWith (single_column_matrix armPatterns) fun singleMatrix =>
      MatrixHasWidth singleMatrix 1 ∧
      ∀ (patternPool : PatternPool) (scrutineeValue : RuntimeValue),
        MatrixCovers patternPool singleMatrix [scrutineeValue] →
        ArmsCover patternPool armPatterns.val scrutineeValue := by
  unfold single_column_matrix
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
    vec_with_capacity_eq, bind_ok]
  unfold single_column_matrix_loop
  apply succeedsWith_bind
    (succeedsWith_loop_decr_nat
      (measure := fun state => armPatterns.val.length - state.1.val)
      (invariant := fun state =>
        ∀ (row : PatternRow), row ∈ state.2.val →
          row.head ∈ armPatterns.val ∧ row.tail.val = [])
      (postcondition := fun finalRows =>
        ∀ (row : PatternRow), row ∈ finalRows.val →
          row.head ∈ armPatterns.val ∧ row.tail.val = [])
      (stepBody := fun state => single_column_matrix_loop.body armPatterns state.1 state.2)
      (initialState := (0#usize, Slice.new PatternRow))
      (stepPreserves := by
        intro ⟨index, rowsAcc⟩ hInv
        unfold single_column_matrix_loop.body
        apply succeedsWith_bind (slice_get_usize_spec armPatterns index)
        intro maybeArm hGetArm
        cases maybeArm with
        | none =>
            apply succeedsWith_of_ok
            exact hInv
        | some armId =>
            dsimp only
            rw [vec_new_eq, bind_ok]
            apply succeedsWith_bind
              (vec_push_succeeds rowsAcc { head := armId, tail := Slice.new PatternId })
            intro nextRows hNextRows
            rw [saturating_add_usize_eq, bind_ok]
            apply succeedsWith_of_ok
            have hIdxLt : index.val < armPatterns.val.length :=
              index_lt_of_getElem?_eq_some hGetArm
            have hNotMax : index.val < Usize.max := lt_of_lt_of_le hIdxLt armPatterns.property
            have hNextIdx : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
              saturating_add_one_val index hNotMax
            refine ⟨?_, by dsimp only; rw [hNextIdx]; omega⟩
            intro row hMem
            rw [hNextRows] at hMem
            simp only [List.mem_append, List.mem_singleton] at hMem
            cases hMem with
            | inl oldMem => exact hInv row oldMem
            | inr newEq =>
                subst newEq
                exact ⟨List.mem_of_getElem? hGetArm, rfl⟩)
      (initialValid := by
        intro row hMem
        change row ∈ ([] : List PatternRow) at hMem
        cases hMem))
  intro finalRows hFinalRows
  apply succeedsWith_of_ok
  refine ⟨⟨rfl, ?_⟩, ?_⟩
  · intro row hMem
    exact by simp [(hFinalRows row hMem).2]
  · intro patternPool scrutineeValue hCov
    obtain ⟨row, hMem, hHeadMatch, _⟩ := hCov
    exact ⟨row.head, (hFinalRows row hMem).1, hHeadMatch⟩

/-! ## Section 6: Soundness of `expand_top_disjuncts`

Flattening top-level `Or` alternations preserves matching: any value matched by
one of the newly pushed patterns is matched by the original pattern.
-/

theorem expand_top_disjuncts_sound
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (sourcePattern : PatternId)
    (initialOut : alloc.vec.Vec PatternId) :
    SucceedsWith (expand_top_disjuncts patternPool sourcePattern initialOut) fun finalOut =>
      ∀ (pushedId : PatternId) (runtimeValue : RuntimeValue),
        pushedId ∈ finalOut.val →
        pushedId ∉ initialOut.val →
        PatternMatches patternPool pushedId runtimeValue →
        PatternMatches patternPool sourcePattern runtimeValue := by
  suffices ∀ (bound : Nat) (sourcePattern : PatternId) (initialOut : alloc.vec.Vec PatternId),
      sourcePattern.val = bound →
      SucceedsWith (expand_top_disjuncts patternPool sourcePattern initialOut) fun finalOut =>
        ∀ (pushedId : PatternId) (runtimeValue : RuntimeValue),
          pushedId ∈ finalOut.val →
          pushedId ∉ initialOut.val →
          PatternMatches patternPool pushedId runtimeValue →
          PatternMatches patternPool sourcePattern runtimeValue by
    exact this sourcePattern.val sourcePattern initialOut rfl
  intro bound
  induction bound using Nat.strong_induction_on with
  | _ bound inductiveHyp =>
      intro sourcePattern initialOut eqBound
      rw [expand_top_disjuncts]
      apply succeedsWith_bind (patternPool_node_spec patternPool sourcePattern)
      intro storedNode hNodeEq
      cases storedNode with
      | Wildcard =>
          apply succeedsWith_mono (vec_push_succeeds initialOut sourcePattern)
          intro finalOut hFinal pushedId runtimeValue hMem hNotInit hMatch
          rw [hFinal] at hMem
          simp only [List.mem_append, List.mem_singleton] at hMem
          cases hMem with
          | inl oldMem => exact False.elim (hNotInit oldMem)
          | inr eqSrc => exact eqSrc ▸ hMatch
      | Constructor _ _ =>
          apply succeedsWith_mono (vec_push_succeeds initialOut sourcePattern)
          intro finalOut hFinal pushedId runtimeValue hMem hNotInit hMatch
          rw [hFinal] at hMem
          simp only [List.mem_append, List.mem_singleton] at hMem
          cases hMem with
          | inl oldMem => exact False.elim (hNotInit oldMem)
          | inr eqSrc => exact eqSrc ▸ hMatch
      | Or alternatives =>
          dsimp only
          rw [vec_deref_eq, bind_ok]
          have hStoredSome : patternPool.nodes.val[sourcePattern.val]? = some (PatternNode.Or alternatives) := by
            unfold lookupPatternNode at hNodeEq
            cases hOpt : patternPool.nodes.val[sourcePattern.val]? with
            | none => rw [hOpt] at hNodeEq; cases hNodeEq
            | some stored => rw [hOpt] at hNodeEq; cases hNodeEq; rfl
          have hAltSmaller : ∀ (altId : PatternId), altId ∈ alternatives.val → altId.val < bound := by
            intro altId hMem
            rw [← eqBound]
            exact poolWellFormed.childrenStrictlySmaller sourcePattern.val
              (PatternNode.Or alternatives) hStoredSome altId hMem
          suffices ∀ (remaining : Nat) (index : Std.Usize) (currentOut : alloc.vec.Vec PatternId),
              alternatives.val.length - index.val = remaining →
              SucceedsWith (expand_top_disjuncts_slice patternPool (vecAsSlice alternatives) index currentOut)
                fun finalOut =>
                  ∀ (pushedId : PatternId) (runtimeValue : RuntimeValue),
                    pushedId ∈ finalOut.val →
                    pushedId ∉ currentOut.val →
                    PatternMatches patternPool pushedId runtimeValue →
                    PatternMatches patternPool sourcePattern runtimeValue by
            exact this (alternatives.val.length - (0#usize).val) 0#usize initialOut rfl
          intro remaining
          induction remaining with
          | zero =>
              intro index currentOut hRem
              rw [expand_top_disjuncts_slice]
              apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice alternatives) index)
              intro maybeAlt hGetAlt
              cases maybeAlt with
              | none =>
                  apply succeedsWith_of_ok
                  intro _ _ hMem hNotMem; exact False.elim (hNotMem hMem)
              | some _ =>
                  have hLt : index.val < alternatives.val.length :=
                    index_lt_of_getElem?_eq_some hGetAlt
                  omega
          | succ prevRemaining sliceIH =>
              intro index currentOut hRem
              rw [expand_top_disjuncts_slice]
              apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice alternatives) index)
              intro maybeAlt hGetAlt
              cases maybeAlt with
              | none =>
                  apply succeedsWith_of_ok
                  intro _ _ hMem hNotMem; exact False.elim (hNotMem hMem)
              | some altId =>
                  have hAltMem : altId ∈ alternatives.val := List.mem_of_getElem? hGetAlt
                  have hIdxLt : index.val < alternatives.val.length :=
                    index_lt_of_getElem?_eq_some hGetAlt
                  have hNotMax : index.val < Usize.max := lt_of_lt_of_le hIdxLt alternatives.property
                  have hNextIdx : (UScalar.saturating_add index 1#usize).val = index.val + 1 :=
                    saturating_add_one_val index hNotMax
                  apply succeedsWith_bind
                    (inductiveHyp altId.val (hAltSmaller altId hAltMem) altId currentOut rfl)
                  intro midOut hMid
                  rw [saturating_add_usize_eq, bind_ok]
                  apply succeedsWith_mono
                    (sliceIH (UScalar.saturating_add index 1#usize) midOut (by omega))
                  intro finalOut hFinal pushedId runtimeValue hMemFinal hNotCurr hMatch
                  by_cases hInMid : pushedId ∈ midOut.val
                  · exact PatternMatches.orAlternative sourcePattern alternatives altId
                      runtimeValue hNodeEq.symm hAltMem
                      (hMid pushedId runtimeValue hInMid hNotCurr hMatch)
                  · exact hFinal pushedId runtimeValue hMemFinal hInMid hMatch

/-! ## Section 7: Headline Maranget Completeness (`is_useful` and `is_exhaustive`)

We prove the central completeness theorem directly on the extracted Rust
`is_useful` function using well-founded induction on the lexicographic measure
`(totalValueSize valueList, headPatternIndex)`:
- Peeling a `Constructor` or `Wildcard` strictly decreases `totalValueSize`.
- Unrolling an `Or` alternative keeps `valueList` fixed and strictly decreases
  the head `PatternId` index (guaranteed by `WellFormedPool`).

Because `RuntimeValue` trees are finite, this induction works for ALL Buri types
including recursive enums, without requiring any extra termination side conditions
on `TypeModel`.
-/

/-- Total number of constructor nodes in a `RuntimeValue`. Always ≥ 1. -/
def runtimeValueSize : RuntimeValue → Nat
  | RuntimeValue.constructed _ fieldValues => 1 + runtimeValueListSize fieldValues
where
  runtimeValueListSize : List RuntimeValue → Nat
    | [] => 0
    | headValue :: restValues => runtimeValueSize headValue + runtimeValueListSize restValues

private theorem runtimeValueSize_pos (runtimeValue : RuntimeValue) :
    1 ≤ runtimeValueSize runtimeValue := by
  cases runtimeValue
  simp [runtimeValueSize]

private theorem runtimeValueListSize_append (leftValues rightValues : List RuntimeValue) :
    runtimeValueSize.runtimeValueListSize (leftValues ++ rightValues) =
      runtimeValueSize.runtimeValueListSize leftValues +
      runtimeValueSize.runtimeValueListSize rightValues := by
  induction leftValues with
  | nil => simp [runtimeValueSize.runtimeValueListSize]
  | cons headValue restValues inductiveHyp =>
      simp [runtimeValueSize.runtimeValueListSize, inductiveHyp, Nat.add_assoc]

/-- Secondary induction measure: the index of the head pattern (0 if empty). -/
private def vectorHeadIndex : List PatternId → Nat
  | [] => 0
  | headPattern :: _ => headPattern.val

/-- Helper: if `is_useful_or` returns `false`, then for every alternative at or
    after `startIndex`, the recursive `is_useful` call also returned `false`. -/
private theorem is_useful_or_false_every_alternative
    {Model Ty : Type _}
    (typeModelInst : TypeModel Model Ty)
    (model : Model)
    (patternPool : PatternPool)
    (limitValue : Std.Usize)
    (patternMatrix : PatternMatrix)
    (alternatives : Slice PatternId)
    (tailPatterns : Slice PatternId)
    (columnTypes : Slice Ty)
    (chosenAlternative : PatternId)
    (chosenIndex : Nat)
    (startIndex : Std.Usize)
    (afterStart : startIndex.val ≤ chosenIndex)
    (atChosen : alternatives.val[chosenIndex]? = some chosenAlternative)
    (targetProp : Prop)
    (stepImplies :
      ∀ (nextVector : Slice PatternId),
        nextVector.val = chosenAlternative :: tailPatterns.val →
        SucceedsWith
          (is_useful typeModelInst model patternPool limitValue patternMatrix nextVector columnTypes)
          fun result => result = false → targetProp) :
    SucceedsWith
      (is_useful_or typeModelInst model patternPool limitValue patternMatrix
        alternatives startIndex tailPatterns columnTypes)
      fun result => result = false → targetProp := by
  suffices ∀ (remaining : Nat) (currentIndex : Std.Usize),
      alternatives.val.length - currentIndex.val = remaining →
      currentIndex.val ≤ chosenIndex →
      SucceedsWith
        (is_useful_or typeModelInst model patternPool limitValue patternMatrix
          alternatives currentIndex tailPatterns columnTypes)
        fun result => result = false → targetProp by
    exact this (alternatives.val.length - startIndex.val) startIndex rfl afterStart
  intro remaining
  induction remaining with
  | zero =>
      intro currentIndex hRem hLe
      have hChosenLt : chosenIndex < alternatives.val.length :=
        index_lt_of_getElem?_eq_some atChosen
      omega
  | succ prevRemaining inductiveHyp =>
      intro currentIndex hRem hLe
      rw [is_useful_or]
      apply succeedsWith_bind (slice_get_usize_spec alternatives currentIndex)
      intro maybeAlt hGetAlt
      cases maybeAlt with
      | none =>
          have hChosenLt : chosenIndex < alternatives.val.length :=
            index_lt_of_getElem?_eq_some atChosen
          have hGe : alternatives.val.length ≤ currentIndex.val :=
            List.getElem?_eq_none_iff.mp hGetAlt
          omega
      | some altId =>
          simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
            saturating_add_usize_eq, vec_with_capacity_eq, bind_ok]
          apply succeedsWith_bind (vec_push_succeeds (emptyVec PatternId) altId)
          intro vecWithHead hVecHead
          apply succeedsWith_bind (vec_extend_from_slice_patternId_succeeds vecWithHead tailPatterns)
          intro nextVec hNextVec
          rw [vec_deref_eq, bind_ok]
          have hNextVal : nextVec.val = altId :: tailPatterns.val := by
            simp [hNextVec, hVecHead]
          by_cases hIsChosen : currentIndex.val = chosenIndex
          · have hAltEq : altId = chosenAlternative := by
              rw [hIsChosen, atChosen] at hGetAlt
              exact Option.some.inj hGetAlt.symm
            subst hAltEq
            apply succeedsWith_bind (stepImplies (vecAsSlice nextVec) hNextVal)
            intro callResult hCallResult
            cases callResult with
            | true =>
                simp only [↓reduceIte]
                apply succeedsWith_of_ok
                intro hFalse; cases hFalse
            | false =>
                simp only [Bool.false_eq_true, ↓reduceIte]
                refine ⟨fun _ _ _ => ?_⟩
                exact hCallResult rfl
          · have hIdxLt : currentIndex.val < alternatives.val.length :=
              index_lt_of_getElem?_eq_some hGetAlt
            have hNotMax : currentIndex.val < Usize.max := lt_of_lt_of_le hIdxLt alternatives.property
            have hNextIdx : (UScalar.saturating_add currentIndex 1#usize).val = currentIndex.val + 1 :=
              saturating_add_one_val currentIndex hNotMax
            refine ⟨fun finalOutput eqBind hFalse => ?_⟩
            obtain ⟨callResult, _, eqRest⟩ := rustm_bind_eq_ok eqBind
            cases callResult with
            | true =>
                simp only [↓reduceIte] at eqRest
                have hOk := congrArg Option.ofRustM eqRest
                simp [Option.ofRustM, RustM.match.ok] at hOk
                rw [hOk] at hFalse
                cases hFalse
            | false =>
                simp only [Bool.false_eq_true, ↓reduceIte] at eqRest
                exact (inductiveHyp (UScalar.saturating_add currentIndex 1#usize) (by omega) (by omega)).ofOk finalOutput eqRest hFalse

/-- Helper: `Vec.extend_from_slice` for any `Copy` type whose `clone` returns `ok x`
    (or more generally whenever `extend_from_slice` succeeds with `ok extended`,
    we only need the `FaithfulTypeModel` property when `clone` is lawful).
    In Buri, `TypeModel::Ty` is `Copy`, so `clone` is `ok x`. -/
def LawfulCopyClone {Ty : Type _} (copyInst : core.marker.Copy Ty) : Prop :=
  ∀ (tyValue : Ty), copyInst.cloneCloneInst.clone tyValue = ok tyValue

private theorem vec_extend_from_slice_lawful_copy
    {Ty : Type _}
    (copyInst : core.marker.Copy Ty)
    (lawfulCopy : LawfulCopyClone copyInst)
    (destVec : alloc.vec.Vec Ty)
    (sourceSlice : Slice Ty) :
    SucceedsWith
      (alloc.vec.Vec.extend_from_slice copyInst.cloneCloneInst destVec sourceSlice)
      fun extended => extended.val = destVec.val ++ sourceSlice.val := by
  refine ⟨fun output eqExtend => ?_⟩
  unfold alloc.vec.Vec.extend_from_slice at eqExtend
  obtain ⟨extended, eqSeq, eqOut⟩ := rustm_std_bind_eq_ok eqExtend
  have hEq : extended = output := by
    have hOk := congrArg Option.ofRustM eqOut
    simp [Option.ofRustM, RustM.match.ok] at hOk
    exact hOk
  subst hEq
  have mapCloneEq :
      ∀ (items : List Ty),
        items.mapM copyInst.cloneCloneInst.clone = ok items := by
    intro items
    induction items with
    | nil => rfl
    | cons headItem restItems inductiveHyp =>
        simp [List.mapM_cons, lawfulCopy headItem, bind_tc_ok, inductiveHyp, pure]
  dsimp only [rust_primitives.sequence.seq_extend] at eqSeq
  rw [mapCloneEq, RustM.match.ok] at eqSeq
  dsimp only at eqSeq
  split at eqSeq
  · have hEq := ok_inj eqSeq
    rw [← hEq]
    exact slice_from_val _ _
  · have hCheck := congrArg Option.ofRustM eqSeq
    simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck

private theorem valuesHaveTypes_append
    {Ty : Type _}
    {ValueHasType : Ty → RuntimeValue → Prop}
    {leftTypes rightTypes : List Ty}
    {leftValues rightValues : List RuntimeValue}
    (leftTyped : ValuesHaveTypes ValueHasType leftTypes leftValues)
    (rightTyped : ValuesHaveTypes ValueHasType rightTypes rightValues) :
    ValuesHaveTypes ValueHasType (leftTypes ++ rightTypes) (leftValues ++ rightValues) := by
  refine ⟨by simp [leftTyped.1, rightTyped.1], ?_⟩
  intro columnIndex columnType columnValue hGetType hGetVal
  have hLeftLen := leftTyped.1
  by_cases hLeft : columnIndex < leftTypes.length
  · rw [List.getElem?_append_left hLeft] at hGetType
    rw [List.getElem?_append_left (by omega)] at hGetVal
    exact leftTyped.2 columnIndex columnType columnValue hGetType hGetVal
  · rw [List.getElem?_append_right (Nat.le_of_not_lt hLeft)] at hGetType
    rw [List.getElem?_append_right (by omega)] at hGetVal
    exact rightTyped.2 (columnIndex - leftTypes.length) columnType columnValue hGetType
      (by simpa [leftTyped.1] using hGetVal)

private theorem patternListMatches_append
    {patternPool : PatternPool}
    {leftPatterns rightPatterns : List PatternId}
    {leftValues rightValues : List RuntimeValue}
    (leftMatches : PatternListMatches patternPool leftPatterns leftValues)
    (rightMatches : PatternListMatches patternPool rightPatterns rightValues) :
    PatternListMatches patternPool (leftPatterns ++ rightPatterns) (leftValues ++ rightValues) := by
  refine ⟨by simp [leftMatches.1, rightMatches.1], ?_⟩
  intro columnIndex patternId columnValue hGetPat hGetVal
  have hLeftLen := leftMatches.1
  by_cases hLeft : columnIndex < leftPatterns.length
  · rw [List.getElem?_append_left hLeft] at hGetPat
    rw [List.getElem?_append_left (by omega)] at hGetVal
    exact leftMatches.2 columnIndex patternId columnValue hGetPat hGetVal
  · rw [List.getElem?_append_right (Nat.le_of_not_lt hLeft)] at hGetPat
    rw [List.getElem?_append_right (by omega)] at hGetVal
    exact rightMatches.2 (columnIndex - leftPatterns.length) patternId columnValue hGetPat
      (by simpa [leftMatches.1] using hGetVal)

/-- Helper: if `is_useful_all_constructors` returns `false`, then the chosen
    constructor `targetCtor` at `chosenIndex` yields `targetProp`. -/
private theorem is_useful_all_constructors_false_at_ctor
    {Model Ty : Type _}
    (typeModelInst : TypeModel Model Ty)
    (model : Model)
    (patternPool : PatternPool)
    (limitValue : Std.Usize)
    (patternMatrix : PatternMatrix)
    (headType : Ty)
    (tailPatterns : Slice PatternId)
    (restTypes : Slice Ty)
    (allCtors : Slice Constructor)
    (targetCtor : Constructor)
    (chosenIndex : Nat)
    (startIndex : Std.Usize)
    (afterStart : startIndex.val ≤ chosenIndex)
    (atChosen : allCtors.val[chosenIndex]? = some targetCtor)
    (targetProp : Prop)
    (stepImplies :
      SucceedsWith
        (Std.bind (typeModelInst.constructor_arity model targetCtor headType) fun arity =>
         Std.bind (specialize_matrix patternPool patternMatrix targetCtor arity) fun specialized =>
         Std.bind (core.slice.Slice.len tailPatterns) fun tailLen =>
         Std.bind (core.num.Usize.saturating_add arity tailLen) fun cap =>
         Std.bind (alloc.vec.Vec.with_capacity PatternId cap) fun nextVec0 =>
         Std.bind (push_wildcards nextVec0 arity) fun nextVec1 =>
         Std.bind (alloc.vec.Vec.extend_from_slice PatternId.Insts.CoreCloneClone nextVec1 tailPatterns) fun nextVec2 =>
         Std.bind (typeModelInst.field_types model targetCtor headType) fun nextTypes0 =>
         Std.bind (alloc.vec.Vec.extend_from_slice typeModelInst.coremarkerCopyInst.cloneCloneInst nextTypes0 restTypes) fun nextTypes1 =>
         Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref nextVec2) fun vecSlice =>
         Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref nextTypes1) fun typeSlice =>
           is_useful typeModelInst model patternPool limitValue specialized vecSlice typeSlice)
        fun result => result = false → targetProp) :
    SucceedsWith
      (is_useful_all_constructors typeModelInst model patternPool limitValue
        patternMatrix headType tailPatterns restTypes allCtors startIndex)
      fun result => result = false → targetProp := by
  suffices ∀ (remaining : Nat) (currentIndex : Std.Usize),
      allCtors.val.length - currentIndex.val = remaining →
      currentIndex.val ≤ chosenIndex →
      SucceedsWith
        (is_useful_all_constructors typeModelInst model patternPool limitValue
          patternMatrix headType tailPatterns restTypes allCtors currentIndex)
        fun result => result = false → targetProp by
    exact this (allCtors.val.length - startIndex.val) startIndex rfl afterStart
  intro remaining
  induction remaining with
  | zero =>
      intro currentIndex hRem hLe
      have hChosenLt : chosenIndex < allCtors.val.length :=
        index_lt_of_getElem?_eq_some atChosen
      omega
  | succ prevRemaining inductiveHyp =>
      intro currentIndex hRem hLe
      rw [is_useful_all_constructors]
      apply succeedsWith_bind (slice_get_usize_spec allCtors currentIndex)
      intro maybeCtor hGetCtor
      cases maybeCtor with
      | none =>
          have hChosenLt : chosenIndex < allCtors.val.length :=
            index_lt_of_getElem?_eq_some atChosen
          have hGe : allCtors.val.length ≤ currentIndex.val :=
            List.getElem?_eq_none_iff.mp hGetCtor
          omega
      | some ctor =>
          by_cases hIsChosen : currentIndex.val = chosenIndex
          · have hCtorEq : ctor = targetCtor := by
              rw [hIsChosen, atChosen] at hGetCtor
              exact Option.some.inj hGetCtor.symm
            subst hCtorEq
            refine ⟨fun finalOutput eqBody hFalse => ?_⟩
            obtain ⟨arity, eqArity, eq1⟩ := rustm_bind_eq_ok eqBody
            obtain ⟨specialized, eqSpec, eq2⟩ := rustm_bind_eq_ok eq1
            obtain ⟨tailLen, eqLen, eq3⟩ := rustm_bind_eq_ok eq2
            obtain ⟨cap, eqCap, eq4⟩ := rustm_bind_eq_ok eq3
            obtain ⟨nextVec0, eqVec0, eq5⟩ := rustm_bind_eq_ok eq4
            obtain ⟨nextVec1, eqVec1, eq6⟩ := rustm_bind_eq_ok eq5
            obtain ⟨nextVec2, eqVec2, eq7⟩ := rustm_bind_eq_ok eq6
            obtain ⟨nextTypes0, eqTypes0, eq8⟩ := rustm_bind_eq_ok eq7
            obtain ⟨nextTypes1, eqTypes1, eq9⟩ := rustm_bind_eq_ok eq8
            obtain ⟨vecSlice, eqVecSlice, eq10⟩ := rustm_bind_eq_ok eq9
            obtain ⟨typeSlice, eqTypeSlice, eq11⟩ := rustm_bind_eq_ok eq10
            obtain ⟨callResult, eqCall, eqBranch⟩ := rustm_bind_eq_ok eq11
            have eqStep :
                (Std.bind (typeModelInst.constructor_arity model ctor headType) fun arity =>
                 Std.bind (specialize_matrix patternPool patternMatrix ctor arity) fun specialized =>
                 Std.bind (core.slice.Slice.len tailPatterns) fun tailLen =>
                 Std.bind (core.num.Usize.saturating_add arity tailLen) fun cap =>
                 Std.bind (alloc.vec.Vec.with_capacity PatternId cap) fun nextVec0 =>
                 Std.bind (push_wildcards nextVec0 arity) fun nextVec1 =>
                 Std.bind (alloc.vec.Vec.extend_from_slice PatternId.Insts.CoreCloneClone nextVec1 tailPatterns) fun nextVec2 =>
                 Std.bind (typeModelInst.field_types model ctor headType) fun nextTypes0 =>
                 Std.bind (alloc.vec.Vec.extend_from_slice typeModelInst.coremarkerCopyInst.cloneCloneInst nextTypes0 restTypes) fun nextTypes1 =>
                 Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref nextVec2) fun vecSlice =>
                 Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref nextTypes1) fun typeSlice =>
                   is_useful typeModelInst model patternPool limitValue specialized vecSlice typeSlice) =
                ok callResult := by
              rw [eqArity, bind_ok, eqSpec, bind_ok, eqLen, bind_ok, eqCap, bind_ok,
                eqVec0, bind_ok, eqVec1, bind_ok, eqVec2, bind_ok, eqTypes0, bind_ok,
                eqTypes1, bind_ok, eqVecSlice, bind_ok, eqTypeSlice, bind_ok, eqCall]
            cases callResult with
            | true =>
                simp only [↓reduceIte] at eqBranch
                have hOk := congrArg Option.ofRustM eqBranch
                simp [Option.ofRustM, RustM.match.ok] at hOk
                rw [hOk] at hFalse
                cases hFalse
            | false =>
                exact stepImplies.ofOk false eqStep rfl
          · have hIdxLt : currentIndex.val < allCtors.val.length :=
              index_lt_of_getElem?_eq_some hGetCtor
            have hNotMax : currentIndex.val < Usize.max := lt_of_lt_of_le hIdxLt allCtors.property
            have hNextIdx : (UScalar.saturating_add currentIndex 1#usize).val = currentIndex.val + 1 :=
              saturating_add_one_val currentIndex hNotMax
            refine ⟨fun finalOutput eqBody hFalse => ?_⟩
            obtain ⟨_, _, eq1⟩ := rustm_bind_eq_ok eqBody
            obtain ⟨_, _, eq2⟩ := rustm_bind_eq_ok eq1
            obtain ⟨_, _, eq3⟩ := rustm_bind_eq_ok eq2
            obtain ⟨_, _, eq4⟩ := rustm_bind_eq_ok eq3
            obtain ⟨_, _, eq5⟩ := rustm_bind_eq_ok eq4
            obtain ⟨_, _, eq6⟩ := rustm_bind_eq_ok eq5
            obtain ⟨_, _, eq7⟩ := rustm_bind_eq_ok eq6
            obtain ⟨_, _, eq8⟩ := rustm_bind_eq_ok eq7
            obtain ⟨_, _, eq9⟩ := rustm_bind_eq_ok eq8
            obtain ⟨_, _, eq10⟩ := rustm_bind_eq_ok eq9
            obtain ⟨_, _, eq11⟩ := rustm_bind_eq_ok eq10
            obtain ⟨callResult, _, eqBranch⟩ := rustm_bind_eq_ok eq11
            cases callResult with
            | true =>
                simp only [↓reduceIte] at eqBranch
                have hOk := congrArg Option.ofRustM eqBranch
                simp [Option.ofRustM, RustM.match.ok] at hOk
                rw [hOk] at hFalse
                cases hFalse
            | false =>
                simp only [Bool.false_eq_true, ↓reduceIte, saturating_add_usize_eq, bind_ok] at eqBranch
                exact (inductiveHyp (UScalar.saturating_add currentIndex 1#usize) (by omega) (by omega)).ofOk finalOutput eqBranch hFalse

/-- **Maranget Completeness Theorem** directly on the Hax-extracted Rust `is_useful`.

If `is_useful` returns `ok false` for a well-formed pattern pool, faithful type
model, and width-consistent matrix, then every well-typed tuple of runtime values
matched by `candidateVector` is covered by `patternMatrix`. -/
theorem is_useful_false_implies_covered
    {Model Ty : Type _}
    (typeModelInst : TypeModel Model Ty)
    (lawfulCopy : LawfulCopyClone typeModelInst.coremarkerCopyInst)
    (model : Model)
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (limitValue : Std.Usize)
    (ValueHasType : Ty → RuntimeValue → Prop)
    (typeModelFaithful : FaithfulTypeModel typeModelInst model limitValue ValueHasType)
    (patternMatrix : PatternMatrix)
    (candidateVector : Slice PatternId)
    (columnTypes : Slice Ty)
    (valueList : List RuntimeValue)
    (matrixWidthOk : MatrixHasWidth patternMatrix candidateVector.val.length)
    (valuesTyped : ValuesHaveTypes ValueHasType columnTypes.val valueList)
    (vectorMatches : PatternListMatches patternPool candidateVector.val valueList) :
    SucceedsWith
      (is_useful typeModelInst model patternPool limitValue patternMatrix candidateVector columnTypes)
      fun result => result = false → MatrixCovers patternPool patternMatrix valueList := by
  suffices ∀ (sizeBound : Nat) (headBound : Nat)
      (patternMatrix : PatternMatrix)
      (candidateVector : Slice PatternId)
      (columnTypes : Slice Ty)
      (valueList : List RuntimeValue),
      runtimeValueSize.runtimeValueListSize valueList = sizeBound →
      vectorHeadIndex candidateVector.val = headBound →
      MatrixHasWidth patternMatrix candidateVector.val.length →
      ValuesHaveTypes ValueHasType columnTypes.val valueList →
      PatternListMatches patternPool candidateVector.val valueList →
      SucceedsWith
        (is_useful typeModelInst model patternPool limitValue patternMatrix candidateVector columnTypes)
        fun result => result = false → MatrixCovers patternPool patternMatrix valueList by
    exact this
      (runtimeValueSize.runtimeValueListSize valueList)
      (vectorHeadIndex candidateVector.val)
      patternMatrix candidateVector columnTypes valueList
      rfl rfl matrixWidthOk valuesTyped vectorMatches
  intro sizeBound
  induction sizeBound using Nat.strong_induction_on with
  | _ sizeBound sizeIH =>
      intro headBound
      induction headBound using Nat.strong_induction_on with
      | _ headBound headIH =>
          intro patternMatrix candidateVector columnTypes valueList
            eqSize eqHead hMatrixWidth hValuesTyped hVectorMatches
          rw [is_useful]
          apply succeedsWith_bind (slice_first_spec candidateVector)
          intro maybeHead hHeadSlice
          cases maybeHead with
          | none =>
              have hEmptyValues : valueList = [] :=
                List.eq_nil_of_length_eq_zero (by rw [← hVectorMatches.1, hHeadSlice]; rfl)
              subst hEmptyValues
              exact patternMatrix_is_empty_zero_width patternMatrix
                (by simpa [hHeadSlice] using hMatrixWidth)
          | some headPattern =>
              obtain ⟨tailPatList, hVecEq⟩ := hHeadSlice
              cases valueList with
              | nil =>
                  have hLen := hVectorMatches.1
                  simp [hVecEq] at hLen
              | cons headValue restValues =>
                  cases hColTypes : columnTypes.val with
                  | nil =>
                      have hLen := hValuesTyped.1
                      simp [hColTypes] at hLen
                  | cons headType restTypeList =>
                      have hHeadTyped : ValueHasType headType headValue :=
                        hValuesTyped.2 0 headType headValue (by simp [hColTypes]) rfl
                      have hRestTyped : ValuesHaveTypes ValueHasType restTypeList restValues := by
                        refine ⟨by simpa [hColTypes] using hValuesTyped.1, ?_⟩
                        intro colIdx colTy colVal hGetTy hGetVal
                        exact hValuesTyped.2 (colIdx + 1) colTy colVal
                          (by simpa [hColTypes] using hGetTy) hGetVal
                      have hHeadMatches : PatternMatches patternPool headPattern headValue :=
                        hVectorMatches.2 0 headPattern headValue (by simp [hVecEq]) rfl
                      have hTailMatches : PatternListMatches patternPool tailPatList restValues := by
                        refine ⟨by simpa [hVecEq] using hVectorMatches.1, ?_⟩
                        intro colIdx patId colVal hGetPat hGetVal
                        exact hVectorMatches.2 (colIdx + 1) patId colVal
                          (by simpa [hVecEq] using hGetPat) hGetVal
                      have hMatrixWidthSucc : MatrixHasWidth patternMatrix (tailPatList.length + 1) := by
                        simpa [hVecEq] using hMatrixWidth
                      apply succeedsWith_bind (slice_get_range_from_one_spec candidateVector)
                      intro maybeTail hMaybeTail
                      have hEmptySliceEq : core.array.Array.as_slice (Std.Array.empty PatternId) = ok (Array.to_slice (Std.Array.empty PatternId)) := rfl
                      rw [hEmptySliceEq, bind_ok]
                      apply succeedsWith_bind (option_unwrap_or_tail_val candidateVector maybeTail hMaybeTail)
                      intro tailSlice hTailSlice
                      have hTailSliceVal : tailSlice.val = tailPatList := by
                        simp [hTailSlice, hVecEq]
                      have hFirstTypeSpec :
                          SucceedsWith (first_type_or_fallback typeModelInst model columnTypes)
                            fun resolvedHeadType => resolvedHeadType = headType := by
                        unfold first_type_or_fallback
                        apply succeedsWith_bind (slice_first_spec columnTypes)
                        intro maybeTy hTy
                        cases maybeTy with
                        | none => rw [hColTypes] at hTy; cases hTy
                        | some firstTy =>
                            obtain ⟨_, hEqList⟩ := hTy
                            rw [hColTypes] at hEqList
                            cases hEqList
                            exact succeedsWith_of_ok rfl
                      apply succeedsWith_bind hFirstTypeSpec
                      intro resolvedHeadType hEqHeadType
                      subst hEqHeadType
                      apply succeedsWith_bind (slice_get_range_from_one_spec columnTypes)
                      intro maybeRestTypes hMaybeRestTypes
                      have hEmptySliceEq : core.array.Array.as_slice (Std.Array.empty Ty) = ok (Array.to_slice (Std.Array.empty Ty)) := rfl
                      rw [hEmptySliceEq, bind_ok]
                      apply succeedsWith_bind (option_unwrap_or_tail_val columnTypes maybeRestTypes hMaybeRestTypes)
                      intro restTypesSlice hRestTypesSlice
                      have hRestTypesVal : restTypesSlice.val = restTypeList := by
                        simp [hRestTypesSlice, hColTypes]
                      apply succeedsWith_bind (patternPool_node_spec patternPool headPattern)
                      intro headNode hHeadNode
                      cases headNode with
                      | Or alternatives =>
                          dsimp only
                          rw [vec_deref_eq, bind_ok]
                          have hStoredSome :
                              patternPool.nodes.val[headPattern.val]? = some (PatternNode.Or alternatives) := by
                            unfold lookupPatternNode at hHeadNode
                            cases hOpt : patternPool.nodes.val[headPattern.val]? with
                            | none => rw [hOpt] at hHeadNode; cases hHeadNode
                            | some stored => rw [hOpt] at hHeadNode; cases hHeadNode; rfl
                          cases hHeadMatches with
                          | wildcard _ _ hWild => rw [← hHeadNode] at hWild; cases hWild
                          | constructor _ _ _ _ hCtor _ => rw [← hHeadNode] at hCtor; cases hCtor
                          | orAlternative _ alts2 chosenAlt _ hOr2 hAltMem hAltMatch =>
                              rw [← hHeadNode] at hOr2
                              cases hOr2
                              obtain ⟨chosenIndex, hChosenLt, hChosenGet⟩ :=
                                List.getElem_of_mem hAltMem
                              have hChosenAt : alternatives.val[chosenIndex]? = some chosenAlt := by
                                simp [List.getElem?_eq_getElem hChosenLt, hChosenGet]
                              have hChosenSmaller : chosenAlt.val < headBound := by
                                have hHeadEq : headPattern.val = headBound := by
                                  simpa [hVecEq, vectorHeadIndex] using eqHead
                                rw [← hHeadEq]
                                exact poolWellFormed.childrenStrictlySmaller headPattern.val
                                  (PatternNode.Or alternatives) hStoredSome chosenAlt hAltMem
                              apply is_useful_or_false_every_alternative
                                typeModelInst model patternPool limitValue patternMatrix
                                (vecAsSlice alternatives) tailSlice columnTypes chosenAlt chosenIndex 0#usize
                                (Nat.zero_le _) hChosenAt
                              intro nextVec hNextVecVal
                              have hNextPatMatches :
                                  PatternListMatches patternPool nextVec.val (headValue :: restValues) := by
                                rw [hNextVecVal, hTailSliceVal]
                                refine ⟨by simp [hTailMatches.1], ?_⟩
                                intro colIdx patId colVal hGetPat hGetVal
                                cases colIdx with
                                | zero =>
                                    simp only [List.getElem?_cons_zero, Option.some.injEq] at hGetPat hGetVal
                                    subst hGetPat; subst hGetVal
                                    exact hAltMatch
                                | succ prevIdx =>
                                    exact hTailMatches.2 prevIdx patId colVal hGetPat hGetVal
                              exact headIH chosenAlt.val hChosenSmaller
                                patternMatrix nextVec columnTypes (headValue :: restValues)
                                eqSize (by simp [hNextVecVal, vectorHeadIndex])
                                (by rw [hNextVecVal, hTailSliceVal]; exact hMatrixWidthSucc)
                                hValuesTyped hNextPatMatches
                      | Constructor targetCtor subpatterns =>
                          dsimp only
                          rw [vec_deref_eq, bind_ok]
                          cases hHeadMatches with
                          | wildcard _ _ hWild => rw [← hHeadNode] at hWild; cases hWild
                          | orAlternative _ _ _ _ hOr _ _ => rw [← hHeadNode] at hOr; cases hOr
                          | constructor _ ctor2 subs2 fieldValues hCtor2 hFieldsMatch =>
                              rw [← hHeadNode] at hCtor2
                              cases hCtor2
                              obtain ⟨arity, fieldTypeVec, hArityEq, hFieldTypesEq, hArityLen,
                                hFieldTypesLen, hFieldValuesTyped⟩ :=
                                typeModelFaithful.constructorFieldsWellTyped
                                  resolvedHeadType targetCtor fieldValues hHeadTyped
                              rw [is_useful_constructor, hArityEq, bind_ok]
                              apply succeedsWith_bind
                                (specialize_matrix_sound patternPool poolWellFormed patternMatrix
                                  tailPatList.length hMatrixWidthSucc targetCtor arity
                                  fieldValues hArityLen.symm)
                              intro specializedMatrix ⟨hSpecWidth, hSpecSound⟩
                              simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
                                saturating_add_usize_eq, vec_with_capacity_eq, bind_ok]
                              apply succeedsWith_bind
                                (push_padded_subpatterns_spec (emptyVec PatternId) (vecAsSlice subpatterns) arity)
                              intro paddedVec hPadded
                              apply succeedsWith_bind
                                (vec_extend_from_slice_patternId_succeeds paddedVec tailSlice)
                              intro nextVec hNextVec
                              rw [hFieldTypesEq, bind_ok]
                              apply succeedsWith_bind
                                (vec_extend_from_slice_lawful_copy
                                  typeModelInst.coremarkerCopyInst lawfulCopy fieldTypeVec restTypesSlice)
                              intro nextTypes hNextTypes
                              rw [vec_deref_eq, bind_ok, vec_deref_eq, bind_ok]
                              have hNextVecVal :
                                  nextVec.val =
                                    List.ofFn (fun (fieldIndex : Fin arity.val) =>
                                      subpatternAtOrWildcard subpatterns.val fieldIndex.val) ++
                                      tailPatList := by
                                rw [hNextVec, hPadded, emptyVec_val, List.nil_append, hTailSliceVal]
                                rfl
                              have hNextTypesVal :
                                  nextTypes.val = fieldTypeVec.val ++ restTypeList := by
                                rw [hNextTypes, hRestTypesVal]
                              have hSizeSmaller :
                                  runtimeValueSize.runtimeValueListSize (fieldValues ++ restValues) < sizeBound := by
                                rw [← eqSize, runtimeValueListSize_append]
                                simp [runtimeValueSize, runtimeValueSize.runtimeValueListSize]
                              have hNextTyped :
                                  ValuesHaveTypes ValueHasType nextTypes.val (fieldValues ++ restValues) := by
                                rw [hNextTypesVal]
                                exact valuesHaveTypes_append ⟨hFieldTypesLen, hFieldValuesTyped⟩ hRestTyped
                              have hNextMatches :
                                  PatternListMatches patternPool nextVec.val (fieldValues ++ restValues) := by
                                rw [hNextVecVal]
                                apply patternListMatches_append _ hTailMatches
                                refine ⟨by simp [hArityLen], ?_⟩
                                intro fieldIndex patId fieldValue hGetPat hGetVal
                                have hFieldLt : fieldIndex < arity.val := by
                                  rw [hArityLen]
                                  exact index_lt_of_getElem?_eq_some hGetVal
                                simp only [List.getElem?_ofFn, hFieldLt, ↓reduceDIte,
                                  Option.some.injEq] at hGetPat
                                subst hGetPat
                                exact hFieldsMatch fieldIndex fieldValue hGetVal
                              apply succeedsWith_mono
                                (sizeIH
                                  (runtimeValueSize.runtimeValueListSize (fieldValues ++ restValues))
                                  hSizeSmaller
                                  (vectorHeadIndex nextVec.val)
                                  specializedMatrix nextVec nextTypes (fieldValues ++ restValues)
                                  rfl rfl
                                  (by rw [hNextVecVal]; simpa [List.length_append] using hSpecWidth)
                                  hNextTyped hNextMatches)
                              intro callResult hCall hFalse
                              exact hSpecSound restValues (hCall hFalse)
                      | Wildcard =>
                          rw [is_useful_wildcard]
                          have hDefaultBranch :
                              SucceedsWith
                                (Std.bind (default_matrix patternPool patternMatrix) fun defMatrix =>
                                  is_useful typeModelInst model patternPool limitValue
                                    defMatrix tailSlice restTypesSlice)
                                fun result =>
                                  result = false →
                                  MatrixCovers patternPool patternMatrix (headValue :: restValues) := by
                            apply succeedsWith_bind
                              (default_matrix_sound patternPool poolWellFormed patternMatrix
                                tailPatList.length hMatrixWidthSucc)
                            intro defMatrix ⟨hDefWidth, hDefSound⟩
                            have hSizeSmaller :
                                runtimeValueSize.runtimeValueListSize restValues < sizeBound := by
                              have hHeadPos := runtimeValueSize_pos headValue
                              rw [← eqSize]
                              simp only [runtimeValueSize.runtimeValueListSize]
                              omega
                            apply succeedsWith_mono
                              (sizeIH
                                (runtimeValueSize.runtimeValueListSize restValues)
                                hSizeSmaller
                                (vectorHeadIndex tailSlice.val)
                                defMatrix tailSlice restTypesSlice restValues
                                rfl rfl
                                (by rw [hTailSliceVal]; exact hDefWidth)
                                (by rw [hRestTypesVal]; exact hRestTyped)
                                (by rw [hTailSliceVal]; exact hTailMatches))
                            intro callResult hCall hFalse
                            exact hDefSound headValue restValues (hCall hFalse)
                          refine ⟨fun finalOutput eqWild hFalse => ?_⟩
                          obtain ⟨maybeAllCtors, eqAllCtors, eqMatch⟩ := rustm_bind_eq_ok eqWild
                          cases maybeAllCtors with
                          | none =>
                              exact hDefaultBranch.ofOk finalOutput eqMatch hFalse
                          | some allCtors =>
                              dsimp only at eqMatch
                              rw [vec_deref_eq, bind_ok] at eqMatch
                              obtain ⟨allPresent, _, eqIf⟩ := rustm_bind_eq_ok eqMatch
                              cases allPresent with
                              | false =>
                                  simp only [Bool.false_eq_true, ↓reduceIte] at eqIf
                                  exact hDefaultBranch.ofOk finalOutput eqIf hFalse
                              | true =>
                                  simp only [↓reduceIte] at eqIf
                                  cases headValue with
                                  | constructed targetCtor fieldValues =>
                                      have hCtorMem : targetCtor ∈ allCtors.val :=
                                        typeModelFaithful.allConstructorsComplete
                                          resolvedHeadType allCtors
                                          (RuntimeValue.constructed targetCtor fieldValues)
                                          eqAllCtors hHeadTyped
                                      obtain ⟨chosenIndex, hChosenLt, hChosenGet⟩ :=
                                        List.getElem_of_mem hCtorMem
                                      have hChosenAt : allCtors.val[chosenIndex]? = some targetCtor := by
                                        simp [List.getElem?_eq_getElem hChosenLt, hChosenGet]
                                      obtain ⟨arity, fieldTypeVec, hArityEq, hFieldTypesEq,
                                        hArityLen, hFieldTypesLen, hFieldValuesTyped⟩ :=
                                        typeModelFaithful.constructorFieldsWellTyped
                                          resolvedHeadType targetCtor fieldValues hHeadTyped
                                      have hStepSpec :
                                          SucceedsWith
                                            (Std.bind (typeModelInst.constructor_arity model targetCtor resolvedHeadType) fun arity =>
                                             Std.bind (specialize_matrix patternPool patternMatrix targetCtor arity) fun specialized =>
                                             Std.bind (core.slice.Slice.len tailSlice) fun tailLen =>
                                             Std.bind (core.num.Usize.saturating_add arity tailLen) fun cap =>
                                             Std.bind (alloc.vec.Vec.with_capacity PatternId cap) fun nextVec0 =>
                                             Std.bind (push_wildcards nextVec0 arity) fun nextVec1 =>
                                             Std.bind (alloc.vec.Vec.extend_from_slice PatternId.Insts.CoreCloneClone nextVec1 tailSlice) fun nextVec2 =>
                                             Std.bind (typeModelInst.field_types model targetCtor resolvedHeadType) fun nextTypes0 =>
                                             Std.bind (alloc.vec.Vec.extend_from_slice typeModelInst.coremarkerCopyInst.cloneCloneInst nextTypes0 restTypesSlice) fun nextTypes1 =>
                                             Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref nextVec2) fun vecSlice =>
                                             Std.bind (alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref nextTypes1) fun typeSlice =>
                                               is_useful typeModelInst model patternPool limitValue specialized vecSlice typeSlice)
                                            fun result =>
                                              result = false →
                                              MatrixCovers patternPool patternMatrix
                                                (RuntimeValue.constructed targetCtor fieldValues :: restValues) := by
                                        rw [hArityEq, bind_ok]
                                        apply succeedsWith_bind
                                          (specialize_matrix_sound patternPool poolWellFormed
                                            patternMatrix tailPatList.length hMatrixWidthSucc
                                            targetCtor arity fieldValues hArityLen.symm)
                                        intro specializedMatrix ⟨hSpecWidth, hSpecSound⟩
                                        simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
                                          saturating_add_usize_eq, vec_with_capacity_eq, bind_ok]
                                        apply succeedsWith_bind (push_wildcards_spec (emptyVec PatternId) arity)
                                        intro paddedVec hPadded
                                        apply succeedsWith_bind
                                          (vec_extend_from_slice_patternId_succeeds paddedVec tailSlice)
                                        intro nextVec hNextVec
                                        rw [hFieldTypesEq, bind_ok]
                                        apply succeedsWith_bind
                                          (vec_extend_from_slice_lawful_copy
                                            typeModelInst.coremarkerCopyInst lawfulCopy
                                            fieldTypeVec restTypesSlice)
                                        intro nextTypes hNextTypes
                                        rw [vec_deref_eq, bind_ok, vec_deref_eq, bind_ok]
                                        have hNextVecVal :
                                            nextVec.val =
                                              List.replicate arity.val PatternId.WILDCARD ++ tailPatList := by
                                          rw [hNextVec, hPadded, emptyVec_val, List.nil_append, hTailSliceVal]
                                        have hNextTypesVal :
                                            nextTypes.val = fieldTypeVec.val ++ restTypeList := by
                                          rw [hNextTypes, hRestTypesVal]
                                        have hSizeSmaller :
                                            runtimeValueSize.runtimeValueListSize (fieldValues ++ restValues) < sizeBound := by
                                          rw [← eqSize, runtimeValueListSize_append]
                                          simp [runtimeValueSize, runtimeValueSize.runtimeValueListSize]
                                        have hNextTyped :
                                            ValuesHaveTypes ValueHasType nextTypes.val (fieldValues ++ restValues) := by
                                          rw [hNextTypesVal]
                                          exact valuesHaveTypes_append
                                            ⟨hFieldTypesLen, hFieldValuesTyped⟩ hRestTyped
                                        have hNextMatches :
                                            PatternListMatches patternPool nextVec.val (fieldValues ++ restValues) := by
                                          rw [hNextVecVal]
                                          apply patternListMatches_append _ hTailMatches
                                          refine ⟨by simp [hArityLen], ?_⟩
                                          intro fieldIndex patId fieldValue hGetPat _
                                          have hIsWild : patId = PatternId.WILDCARD := by
                                            have hMem := List.mem_of_getElem? hGetPat
                                            exact (List.mem_replicate.mp hMem).2
                                          subst hIsWild
                                          exact PatternMatches.wildcard PatternId.WILDCARD fieldValue
                                            poolWellFormed.wildcardAtZero
                                        apply succeedsWith_mono
                                          (sizeIH
                                            (runtimeValueSize.runtimeValueListSize (fieldValues ++ restValues))
                                            hSizeSmaller
                                            (vectorHeadIndex nextVec.val)
                                            specializedMatrix nextVec nextTypes (fieldValues ++ restValues)
                                            rfl rfl
                                            (by rw [hNextVecVal]; simpa [List.length_append] using hSpecWidth)
                                            hNextTyped hNextMatches)
                                        intro callResult hCall hSubFalse
                                        exact hSpecSound restValues (hCall hSubFalse)
                                      exact (is_useful_all_constructors_false_at_ctor
                                        typeModelInst model patternPool limitValue patternMatrix
                                        resolvedHeadType tailSlice restTypesSlice (vecAsSlice allCtors) targetCtor
                                        chosenIndex 0#usize (Nat.zero_le _) hChosenAt
                                        (MatrixCovers patternPool patternMatrix
                                          (RuntimeValue.constructed targetCtor fieldValues :: restValues))
                                        hStepSpec).ofOk finalOutput eqIf hFalse

/-- **Headline Exhaustiveness Soundness Theorem** directly on the Hax-extracted
    Rust `is_exhaustive` function.

    Whenever `is_exhaustive` returns `ok true`, every well-typed runtime value
    of `scrutineeType` is matched by at least one arm in `armPatterns`. -/
theorem is_exhaustive_sound
    {Model Ty : Type _}
    (typeModelInst : TypeModel Model Ty)
    (lawfulCopy : LawfulCopyClone typeModelInst.coremarkerCopyInst)
    (model : Model)
    (patternPool : PatternPool)
    (poolWellFormed : WellFormedPool patternPool)
    (limitValue : Std.Usize)
    (ValueHasType : Ty → RuntimeValue → Prop)
    (typeModelFaithful : FaithfulTypeModel typeModelInst model limitValue ValueHasType)
    (scrutineeType : Ty)
    (armPatterns : Slice PatternId)
    (scrutineeValue : RuntimeValue)
    (scrutineeTyped : ValueHasType scrutineeType scrutineeValue)
    (reportedExhaustive :
      is_exhaustive typeModelInst model patternPool limitValue scrutineeType armPatterns = ok true) :
    ArmsCover patternPool armPatterns.val scrutineeValue := by
  have hMain :
      SucceedsWith
        (is_exhaustive typeModelInst model patternPool limitValue scrutineeType armPatterns)
        fun accepted =>
          accepted = true → ArmsCover patternPool armPatterns.val scrutineeValue := by
    unfold is_exhaustive
    apply succeedsWith_bind (single_column_matrix_spec armPatterns)
    intro singleMatrix ⟨hWidthOne, hCoversToArms⟩
    simp only [core.array.Array.as_slice, rust_primitives.slice.array_as_slice, bind_ok]
    have hWildSliceVal :
        (Array.to_slice (Array.make 1#usize [PatternId.WILDCARD])).val = [PatternId.WILDCARD] := by
      rfl
    have hTypeSliceVal :
        (Array.to_slice (Array.make 1#usize [scrutineeType])).val = [scrutineeType] := by
      rfl
    have hValuesTyped :
        ValuesHaveTypes ValueHasType
          (Array.to_slice (Array.make 1#usize [scrutineeType])).val [scrutineeValue] := by
      rw [hTypeSliceVal]
      refine ⟨rfl, ?_⟩
      intro colIdx colTy colVal hGetTy hGetVal
      cases colIdx with
      | zero =>
          simp only [List.getElem?_cons_zero, Option.some.injEq] at hGetTy hGetVal
          subst hGetTy; subst hGetVal
          exact scrutineeTyped
      | succ _ => simp at hGetTy
    have hVectorMatches :
        PatternListMatches patternPool
          (Array.to_slice (Array.make 1#usize [PatternId.WILDCARD])).val [scrutineeValue] := by
      rw [hWildSliceVal]
      refine ⟨rfl, ?_⟩
      intro colIdx patId colVal hGetPat hGetVal
      cases colIdx with
      | zero =>
          simp only [List.getElem?_cons_zero, Option.some.injEq] at hGetPat hGetVal
          subst hGetPat; subst hGetVal
          exact PatternMatches.wildcard PatternId.WILDCARD scrutineeValue
            poolWellFormed.wildcardAtZero
      | succ _ => simp at hGetPat
    apply succeedsWith_bind
      (is_useful_false_implies_covered typeModelInst lawfulCopy model patternPool poolWellFormed
        limitValue ValueHasType typeModelFaithful singleMatrix
        (Array.to_slice (Array.make 1#usize [PatternId.WILDCARD]))
        (Array.to_slice (Array.make 1#usize [scrutineeType]))
        [scrutineeValue]
        (by rw [hWildSliceVal]; exact hWidthOne)
        hValuesTyped hVectorMatches)
    intro usefulResult hUseful
    apply succeedsWith_of_ok
    intro hNotUseful
    cases usefulResult with
    | true => simp at hNotUseful
    | false => exact hCoversToArms patternPool scrutineeValue (hUseful rfl)
  exact hMain.ofOk true reportedExhaustive rfl

end BuriKernel.Verification.Exhaustiveness
