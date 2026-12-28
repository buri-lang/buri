import BuriKernel.Verification.CertSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Type-Certificate & Purity Kernel

Every theorem in Section 1–4 proves properties directly about the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.cert.*`) — not a hand-written copy.
Section 5 proves first-principles type safety (`core_progress`, `core_preservation`,
`checked_never_stuck`) and effect-capture isolation for Buri's core calculus.

Main results:
1. `int_fits_kind_iff_in_range`: Hax-extracted `int_fits_kind` returns `ok true`
   if and only if the exact mathematical signed integer fits `IntKindRange`.
2. `prim_binop_result_sound` and `prim_unop_result_sound`: Hax-extracted primitive
   operator checkers enforce `PrimBinOpValid` / `PrimUnOpValid`.
3. `is_concrete_ty_sound`: Hax-extracted `is_concrete_ty` guarantees `IsConcreteType`
   (zero polymorphic `Param` anywhere in the type tree).
4. `ty_may_carry_effect_sound` and `check_lambda_captures_sound`: Hax-extracted
   purity checkers guarantee `TypeEffectFree` and `CapturesAreEffectFree`.
5. `check_call_signature_sound` and `check_loop_continue_sound`: Hax-extracted
   concrete call and `tail_calls` loop-continue checkers guarantee exact parameter
   types, return type, and in-bounds loop entry indices.
6. `coreTyPool_push_preserves_wf`, `coreExprPool_push_preserves_wf`,
   `all_concrete_tys_sound`, `any_may_carry_effect_sound`, `concrete_check_sound`,
   `check_expr_list_sound`, `check_same_ty_list_sound`, and `check_core_expr_sound`:
   Hax-extracted pool construction preserves acyclic well-formedness and
   `check_core_expr` enforces `CoreExprWellTyped` across all 15 `CoreExprNode` variants.
7. `core_progress`, `core_preservation`, and `checked_never_stuck`: first-principles
   type safety for the core language.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.cert
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Cert

private theorem ok_value_inj {Value : Type _} {leftVal rightVal : Value}
    (eqOk : (ok leftVal : RustM Value) = ok rightVal) : leftVal = rightVal := by
  have hOpt := congrArg Option.ofRustM eqOk
  simp [Option.ofRustM, RustM.match.ok] at hOpt
  exact hOpt

private theorem list_index_lt_of_getElem?_some {Elem : Type _} {items : List Elem}
    {index : Nat} {item : Elem} (hGet : items[index]? = some item) :
    index < items.length := by
  by_contra hGe
  rw [List.getElem?_eq_none (Nat.le_of_not_lt hGe)] at hGet
  cases hGet

/-! ## Section 1: Exact 128-Bit Integer Literal Range Soundness & Completeness -/

/-- **Headline Integer-Range Theorem** directly on the Hax-extracted Rust
    `int_fits_kind` function: it accepts `(lowWord, highWord, isNegative, intKind)`
    if and only if the mathematical signed integer `signedMagnitudeValue` lies
    within `IntKindRange intKind`. -/
theorem int_fits_kind_iff_in_range
    (lowWord highWord : Std.U64)
    (isNegative : Bool)
    (intKind : IntKind) :
    SucceedsWith (int_fits_kind lowWord highWord isNegative intKind) fun fits =>
      fits = true ↔ IntKindRange intKind (signedMagnitudeValue lowWord highWord isNegative) := by
  have hLowBound : lowWord.val < 2 ^ 64 := by
    have hMax := lowWord.hBounds
    simpa [U64.numBits, UScalarTy.numBits] using hMax
  have hHighBound : highWord.val < 2 ^ 64 := by
    have hMax := highWord.hBounds
    simpa [U64.numBits, UScalarTy.numBits] using hMax
  unfold int_fits_kind
  simp only [signedMagnitudeValue, IntKindRange]
  by_cases hLowZero : lowWord = 0#u64 <;> by_cases hHighZero : highWord = 0#u64
  · subst hLowZero; subst hHighZero
    cases isNegative <;> cases intKind <;>
      simp only [↓reduceIte, decide_true, bind_ok] <;>
      apply succeedsWith_of_ok <;>
      simp [UScalar.le_equiv]
  · subst hLowZero
    have hHighPos : 0 < highWord.val := by
      by_contra hLe
      exact hHighZero (UScalar.eq_of_val_eq (by simp; omega))
    cases isNegative <;> cases intKind <;>
      simp only [hHighZero, ↓reduceIte, decide_false, Bool.false_eq_true, bind_ok] <;>
      (try split) <;> (try split) <;>
      apply succeedsWith_of_ok <;>
      (simp [UScalar.lt_equiv, UScalar.le_equiv, UScalar.eq_equiv] at *; try omega)
  · subst hHighZero
    have hLowPos : 0 < lowWord.val := by
      by_contra hLe
      exact hLowZero (UScalar.eq_of_val_eq (by simp; omega))
    cases isNegative <;> cases intKind <;>
      simp only [hLowZero, ↓reduceIte, Bool.false_eq_true, bind_ok] <;>
      (try split) <;> (try split) <;>
      apply succeedsWith_of_ok <;>
      (simp [UScalar.lt_equiv, UScalar.le_equiv, UScalar.eq_equiv] at *; try omega)
  · have hLowPos : 0 < lowWord.val := by
      by_contra hLe
      exact hLowZero (UScalar.eq_of_val_eq (by simp; omega))
    have hHighPos : 0 < highWord.val := by
      by_contra hLe
      exact hHighZero (UScalar.eq_of_val_eq (by simp; omega))
    cases isNegative <;> cases intKind <;>
      simp only [hLowZero, hHighZero, ↓reduceIte, Bool.false_eq_true, bind_ok] <;>
      (try split) <;> (try split) <;>
      apply succeedsWith_of_ok <;>
      (simp [UScalar.lt_equiv, UScalar.le_equiv, UScalar.eq_equiv] at *; try omega)

/-! ## Section 2: Primitive Binary and Unary Operator Typing Soundness -/

/-- Whenever the Hax-extracted Rust `prim_binop_result` returns `some resultType`,
    the declarative `PrimBinOpValid` typing rule holds. -/
theorem prim_binop_result_sound (operator : PrimBinOp) (operandType : PrimType) :
    SucceedsWith (prim_binop_result operator operandType) fun maybeResult =>
      match maybeResult with
      | none => True
      | some resultType => PrimBinOpValid operator operandType resultType := by
  cases operator <;> cases operandType <;>
    simp only [prim_binop_result, prim_is_numeric, prim_is_integer, prim_is_float,
      bind_ok, Bool.false_eq_true, ↓reduceIte] <;>
    apply succeedsWith_of_ok <;>
    simp [PrimBinOpValid, IsIntegerPrim, IsFloatPrim]

/-- Whenever the Hax-extracted Rust `prim_unop_result` returns `some resultType`,
    the declarative `PrimUnOpValid` typing rule holds. -/
theorem prim_unop_result_sound (operator : PrimUnOp) (operandType : PrimType) :
    SucceedsWith (prim_unop_result operator operandType) fun maybeResult =>
      match maybeResult with
      | none => True
      | some resultType => PrimUnOpValid operator operandType resultType := by
  cases operator <;> cases operandType
  all_goals
    try (rename_i innerKind; cases innerKind)
  all_goals
    simp only [prim_unop_result, prim_is_signed_int, prim_is_integer, prim_is_float,
      bind_ok, Bool.false_eq_true, ↓reduceIte]
  all_goals
    apply succeedsWith_of_ok
  all_goals
    simp [PrimUnOpValid, IsSignedIntegerPrim, IsIntegerPrim, IsFloatPrim]

/-! ## Section 3: Concreteness, Effect Isolation, and Signature Checkers -/

theorem coreTyPool_get_spec (typePool : CoreTyPool) (typeId : CoreTyId) :
    SucceedsWith (CoreTyPool.get typePool typeId) fun maybeNode =>
      match maybeNode with
      | none => typePool.nodes.val[typeId.val]? = none
      | some storedNode => typePool.nodes.val[typeId.val]? = some storedNode := by
  unfold CoreTyPool.get
  rw [vec_deref_eq, bind_ok]
  apply succeedsWith_mono (slice_get_usize_spec (vecAsSlice typePool.nodes) typeId)
  intro maybeNode hGet
  cases maybeNode <;> simpa [vecAsSlice_val] using hGet

/-- **Concreteness Soundness Theorem** directly on the Hax-extracted Rust
    `is_concrete_ty`: whenever it returns `ok true`, `typeId` is in bounds in
    `typePool` and contains no generic `Param` anywhere in its structure. -/
theorem is_concrete_ty_sound
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (typeId : CoreTyId) :
    SucceedsWith (is_concrete_ty typePool typeId) fun isConcrete =>
      isConcrete = true → IsConcreteType typePool typeId := by
  suffices ∀ (bound : Nat) (currentId : CoreTyId),
      currentId.val = bound →
      SucceedsWith (is_concrete_ty typePool currentId) fun isConcrete =>
        isConcrete = true → IsConcreteType typePool currentId by
    exact this typeId.val typeId rfl
  intro bound
  induction bound using Nat.strong_induction_on with
  | h bound inductiveHyp =>
      intro currentId eqBound
      rw [is_concrete_ty]
      apply succeedsWith_bind (coreTyPool_get_spec typePool currentId)
      intro maybeNode hLookup
      cases maybeNode with
      | none =>
          apply succeedsWith_of_ok
          intro hFalse; cases hFalse
      | some storedNode =>
          have hChildren := poolWellFormed.childrenSmaller currentId.val storedNode hLookup
          cases storedNode with
          | Unit =>
              apply succeedsWith_of_ok
              intro _
              exact IsConcreteType.unit currentId hLookup
          | Prim primType =>
              apply succeedsWith_of_ok
              intro _
              exact IsConcreteType.prim currentId primType hLookup
          | Nominal nominalId =>
              apply succeedsWith_of_ok
              intro _
              exact IsConcreteType.nominal currentId nominalId hLookup
          | Ctx ctxId =>
              apply succeedsWith_of_ok
              intro _
              exact IsConcreteType.ctx currentId ctxId hLookup
          | Param _ =>
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | Array elemType =>
              have hElemLt : elemType.val < bound := by rw [← eqBound]; exact hChildren
              apply succeedsWith_mono (inductiveHyp elemType.val hElemLt elemType rfl)
              intro result hElem hTrue
              exact IsConcreteType.array currentId elemType hLookup (hElem hTrue)
          | Tuple elemTypes =>
              dsimp only
              rw [vec_deref_eq, bind_ok]
              have hAllElem :
                  ∀ (remaining : Nat) (startIndex : Std.Usize),
                    elemTypes.val.length - startIndex.val = remaining →
                    SucceedsWith (all_concrete_tys typePool (vecAsSlice elemTypes) startIndex)
                      fun allOk =>
                        allOk = true →
                        ∀ (pos : Nat) (elemType : CoreTyId),
                          startIndex.val ≤ pos →
                          elemTypes.val[pos]? = some elemType →
                          IsConcreteType typePool elemType := by
                intro remaining
                induction remaining with
                | zero =>
                    intro startIndex hRem
                    rw [all_concrete_tys]
                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice elemTypes) startIndex)
                    intro maybeElem hGetElem
                    cases maybeElem with
                    | none =>
                        apply succeedsWith_of_ok
                        intro _ pos elemType hGe hAt
                        have hLt := list_index_lt_of_getElem?_some hAt
                        omega
                    | some _ =>
                        have hLt := list_index_lt_of_getElem?_some hGetElem
                        simp only [vecAsSlice_val] at hLt
                        omega
                | succ prevRem sliceIH =>
                    intro startIndex hRem
                    rw [all_concrete_tys]
                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice elemTypes) startIndex)
                    intro maybeElem hGetElem
                    cases maybeElem with
                    | none =>
                        apply succeedsWith_of_ok
                        intro _ pos elemType hGe hAt
                        have hLt := list_index_lt_of_getElem?_some hAt
                        simp only [vecAsSlice_val] at hGetElem
                        have hGeLen := List.getElem?_eq_none_iff.mp hGetElem
                        omega
                    | some headElem =>
                        simp only [vecAsSlice_val] at hGetElem
                        have hHeadMem : headElem ∈ elemTypes.val := List.mem_of_getElem? hGetElem
                        have hHeadLt : headElem.val < bound := by
                          rw [← eqBound]
                          exact hChildren headElem hHeadMem
                        have hIdxLt : startIndex.val < elemTypes.val.length :=
                          list_index_lt_of_getElem?_some hGetElem
                        have hNotMax : startIndex.val < Usize.max :=
                          lt_of_lt_of_le hIdxLt elemTypes.property
                        have hNextIdx : (UScalar.saturating_add startIndex 1#usize).val = startIndex.val + 1 :=
                          saturating_add_one_val startIndex hNotMax
                        apply succeedsWith_bind (inductiveHyp headElem.val hHeadLt headElem rfl)
                        intro headOk hHeadSpec
                        cases headOk with
                        | false =>
                            simp only [Bool.false_eq_true, ↓reduceIte]
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | true =>
                            simp only [↓reduceIte, saturating_add_usize_eq, bind_ok]
                            apply succeedsWith_mono
                              (sliceIH (UScalar.saturating_add startIndex 1#usize) (by omega))
                            intro restOk hRestSpec hTrue pos elemType hGe hAt
                            by_cases hEqPos : pos = startIndex.val
                            · subst hEqPos
                              rw [hGetElem] at hAt
                              cases hAt
                              exact hHeadSpec rfl
                            · exact hRestSpec hTrue pos elemType (by omega) hAt
              apply succeedsWith_mono (hAllElem elemTypes.val.length 0#usize (by simp))
              intro result hResult hTrue
              refine IsConcreteType.tuple currentId elemTypes hLookup ?_
              intro elemType hMem
              obtain ⟨pos, hPosLt, hPosEq⟩ := List.getElem_of_mem hMem
              exact hResult hTrue pos elemType (Nat.zero_le _)
                (by simp [List.getElem?_eq_getElem hPosLt, hPosEq])
          | FnTy paramTypes returnType =>
              dsimp only
              rw [vec_deref_eq, bind_ok]
              have hAllParam :
                  ∀ (remaining : Nat) (startIndex : Std.Usize),
                    paramTypes.val.length - startIndex.val = remaining →
                    SucceedsWith (all_concrete_tys typePool (vecAsSlice paramTypes) startIndex)
                      fun allOk =>
                        allOk = true →
                        ∀ (pos : Nat) (paramType : CoreTyId),
                          startIndex.val ≤ pos →
                          paramTypes.val[pos]? = some paramType →
                          IsConcreteType typePool paramType := by
                intro remaining
                induction remaining with
                | zero =>
                    intro startIndex hRem
                    rw [all_concrete_tys]
                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice paramTypes) startIndex)
                    intro maybeParam hGetParam
                    cases maybeParam with
                    | none =>
                        apply succeedsWith_of_ok
                        intro _ pos paramType hGe hAt
                        have hLt := list_index_lt_of_getElem?_some hAt
                        omega
                    | some _ =>
                        have hLt := list_index_lt_of_getElem?_some hGetParam
                        simp only [vecAsSlice_val] at hLt
                        omega
                | succ prevRem sliceIH =>
                    intro startIndex hRem
                    rw [all_concrete_tys]
                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice paramTypes) startIndex)
                    intro maybeParam hGetParam
                    cases maybeParam with
                    | none =>
                        apply succeedsWith_of_ok
                        intro _ pos paramType hGe hAt
                        have hLt := list_index_lt_of_getElem?_some hAt
                        simp only [vecAsSlice_val] at hGetParam
                        have hGeLen := List.getElem?_eq_none_iff.mp hGetParam
                        omega
                    | some headParam =>
                        simp only [vecAsSlice_val] at hGetParam
                        have hHeadMem : headParam ∈ paramTypes.val := List.mem_of_getElem? hGetParam
                        have hHeadLt : headParam.val < bound := by
                          rw [← eqBound]
                          exact hChildren.1 headParam hHeadMem
                        have hIdxLt : startIndex.val < paramTypes.val.length :=
                          list_index_lt_of_getElem?_some hGetParam
                        have hNotMax : startIndex.val < Usize.max :=
                          lt_of_lt_of_le hIdxLt paramTypes.property
                        have hNextIdx : (UScalar.saturating_add startIndex 1#usize).val = startIndex.val + 1 :=
                          saturating_add_one_val startIndex hNotMax
                        apply succeedsWith_bind (inductiveHyp headParam.val hHeadLt headParam rfl)
                        intro headOk hHeadSpec
                        cases headOk with
                        | false =>
                            simp only [Bool.false_eq_true, ↓reduceIte]
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | true =>
                            simp only [↓reduceIte, saturating_add_usize_eq, bind_ok]
                            apply succeedsWith_mono
                              (sliceIH (UScalar.saturating_add startIndex 1#usize) (by omega))
                            intro restOk hRestSpec hTrue pos paramType hGe hAt
                            by_cases hEqPos : pos = startIndex.val
                            · subst hEqPos
                              rw [hGetParam] at hAt
                              cases hAt
                              exact hHeadSpec rfl
                            · exact hRestSpec hTrue pos paramType (by omega) hAt
              apply succeedsWith_bind (hAllParam paramTypes.val.length 0#usize (by simp))
              intro paramsOk hParamsSpec
              cases paramsOk with
              | false =>
                  simp only [Bool.false_eq_true, ↓reduceIte]
                  apply succeedsWith_of_ok
                  intro hFalse; cases hFalse
              | true =>
                  simp only [↓reduceIte]
                  have hRetLt : returnType.val < bound := by rw [← eqBound]; exact hChildren.2
                  apply succeedsWith_mono (inductiveHyp returnType.val hRetLt returnType rfl)
                  intro retOk hRetSpec hTrue
                  refine IsConcreteType.fnTy currentId paramTypes returnType hLookup ?_ (hRetSpec hTrue)
                  intro paramType hMem
                  obtain ⟨pos, hPosLt, hPosEq⟩ := List.getElem_of_mem hMem
                  exact hParamsSpec rfl pos paramType (Nat.zero_le _)
                    (by simp [List.getElem?_eq_getElem hPosLt, hPosEq])

/-- **Effect-Freedom Soundness Theorem** directly on the Hax-extracted Rust
    `ty_may_carry_effect`: whenever it returns `ok false`, `typeId` is provably
    effect-free (`TypeEffectFree`). -/
theorem ty_may_carry_effect_sound
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (typeId : CoreTyId) :
    SucceedsWith (ty_may_carry_effect typePool typeId) fun mayCarry =>
      mayCarry = false → TypeEffectFree typePool typeId := by
  suffices ∀ (bound : Nat) (currentId : CoreTyId),
      currentId.val = bound →
      SucceedsWith (ty_may_carry_effect typePool currentId) fun mayCarry =>
        mayCarry = false → TypeEffectFree typePool currentId by
    exact this typeId.val typeId rfl
  intro bound
  induction bound using Nat.strong_induction_on with
  | h bound inductiveHyp =>
      intro currentId eqBound
      rw [ty_may_carry_effect]
      apply succeedsWith_bind (coreTyPool_get_spec typePool currentId)
      intro maybeNode hLookup
      cases maybeNode with
      | none =>
          apply succeedsWith_of_ok
          intro hFalse; cases hFalse
      | some storedNode =>
          have hChildren := poolWellFormed.childrenSmaller currentId.val storedNode hLookup
          cases storedNode with
          | Unit =>
              apply succeedsWith_of_ok
              intro _
              exact TypeEffectFree.unit currentId hLookup
          | Prim primType =>
              apply succeedsWith_of_ok
              intro _
              exact TypeEffectFree.prim currentId primType hLookup
          | Nominal nominalId =>
              apply succeedsWith_of_ok
              intro _
              exact TypeEffectFree.nominal currentId nominalId hLookup
          | Ctx _ =>
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | Param _ =>
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | Array elemType =>
              have hElemLt : elemType.val < bound := by rw [← eqBound]; exact hChildren
              apply succeedsWith_mono (inductiveHyp elemType.val hElemLt elemType rfl)
              intro result hElem hFalse
              exact TypeEffectFree.array currentId elemType hLookup (hElem hFalse)
          | Tuple elemTypes =>
              dsimp only
              rw [vec_deref_eq, bind_ok]
              have hAnyEffect :
                  ∀ (remaining : Nat) (startIndex : Std.Usize),
                    elemTypes.val.length - startIndex.val = remaining →
                    SucceedsWith (any_may_carry_effect typePool (vecAsSlice elemTypes) startIndex)
                      fun hasEffect =>
                        hasEffect = false →
                        ∀ (pos : Nat) (elemType : CoreTyId),
                          startIndex.val ≤ pos →
                          elemTypes.val[pos]? = some elemType →
                          TypeEffectFree typePool elemType := by
                intro remaining
                induction remaining with
                | zero =>
                    intro startIndex hRem
                    rw [any_may_carry_effect]
                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice elemTypes) startIndex)
                    intro maybeElem hGetElem
                    cases maybeElem with
                    | none =>
                        apply succeedsWith_of_ok
                        intro _ pos elemType hGe hAt
                        have hLt := list_index_lt_of_getElem?_some hAt
                        omega
                    | some _ =>
                        have hLt := list_index_lt_of_getElem?_some hGetElem
                        simp only [vecAsSlice_val] at hLt
                        omega
                | succ prevRem sliceIH =>
                    intro startIndex hRem
                    rw [any_may_carry_effect]
                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice elemTypes) startIndex)
                    intro maybeElem hGetElem
                    cases maybeElem with
                    | none =>
                        apply succeedsWith_of_ok
                        intro _ pos elemType hGe hAt
                        have hLt := list_index_lt_of_getElem?_some hAt
                        simp only [vecAsSlice_val] at hGetElem
                        have hGeLen := List.getElem?_eq_none_iff.mp hGetElem
                        omega
                    | some headElem =>
                        simp only [vecAsSlice_val] at hGetElem
                        have hHeadMem : headElem ∈ elemTypes.val := List.mem_of_getElem? hGetElem
                        have hHeadLt : headElem.val < bound := by
                          rw [← eqBound]
                          exact hChildren headElem hHeadMem
                        have hIdxLt : startIndex.val < elemTypes.val.length :=
                          list_index_lt_of_getElem?_some hGetElem
                        have hNotMax : startIndex.val < Usize.max :=
                          lt_of_lt_of_le hIdxLt elemTypes.property
                        have hNextIdx : (UScalar.saturating_add startIndex 1#usize).val = startIndex.val + 1 :=
                          saturating_add_one_val startIndex hNotMax
                        apply succeedsWith_bind (inductiveHyp headElem.val hHeadLt headElem rfl)
                        intro headEffect hHeadSpec
                        cases headEffect with
                        | true =>
                            simp only [↓reduceIte]
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | false =>
                            simp only [Bool.false_eq_true, ↓reduceIte, saturating_add_usize_eq, bind_ok]
                            apply succeedsWith_mono
                              (sliceIH (UScalar.saturating_add startIndex 1#usize) (by omega))
                            intro restEffect hRestSpec hFalse pos elemType hGe hAt
                            by_cases hEqPos : pos = startIndex.val
                            · subst hEqPos
                              rw [hGetElem] at hAt
                              cases hAt
                              exact hHeadSpec rfl
                            · exact hRestSpec hFalse pos elemType (by omega) hAt
              apply succeedsWith_mono (hAnyEffect elemTypes.val.length 0#usize (by simp))
              intro result hResult hFalse
              refine TypeEffectFree.tuple currentId elemTypes hLookup ?_
              intro elemType hMem
              obtain ⟨pos, hPosLt, hPosEq⟩ := List.getElem_of_mem hMem
              exact hResult hFalse pos elemType (Nat.zero_le _)
                (by simp [List.getElem?_eq_getElem hPosLt, hPosEq])
          | FnTy paramTypes returnType =>
              have hRetLt : returnType.val < bound := by rw [← eqBound]; exact hChildren.2
              apply succeedsWith_mono (inductiveHyp returnType.val hRetLt returnType rfl)
              intro result hRet hFalse
              exact TypeEffectFree.fnTy currentId paramTypes returnType hLookup (hRet hFalse)

/-- **Purity / Effect-Capture Isolation Theorem** directly on the Hax-extracted Rust
    `check_lambda_captures`: whenever it returns `ok true`, every captured local is
    in bounds and has an effect-free type. -/
theorem check_lambda_captures_sound
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (locals : Slice CoreTyId)
    (captures : Slice Std.Usize) :
    SucceedsWith (check_lambda_captures typePool locals captures) fun accepted =>
      accepted = true → CapturesAreEffectFree typePool locals.val captures.val := by
  unfold check_lambda_captures
  suffices ∀ (remaining : Nat) (startIndex : Std.Usize),
      captures.val.length - startIndex.val = remaining →
      SucceedsWith (check_lambda_captures_from typePool locals captures startIndex) fun accepted =>
        accepted = true →
        ∀ (pos : Nat) (capturedLocal : Std.Usize),
          startIndex.val ≤ pos →
          captures.val[pos]? = some capturedLocal →
          ∃ (localType : CoreTyId),
            locals.val[capturedLocal.val]? = some localType ∧
            TypeEffectFree typePool localType by
    apply succeedsWith_mono (this captures.val.length 0#usize (by simp))
    intro accepted hSpec hTrue capturedLocal hMem
    obtain ⟨pos, hPosLt, hPosEq⟩ := List.getElem_of_mem hMem
    exact hSpec hTrue pos capturedLocal (Nat.zero_le _)
      (by simp [List.getElem?_eq_getElem hPosLt, hPosEq])
  intro remaining
  induction remaining with
  | zero =>
      intro startIndex hRem
      rw [check_lambda_captures_from]
      apply succeedsWith_bind (slice_get_usize_spec captures startIndex)
      intro maybeCap hGetCap
      cases maybeCap with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos capturedLocal hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          omega
      | some _ =>
          have hLt := list_index_lt_of_getElem?_some hGetCap
          omega
  | succ prevRem inductiveHyp =>
      intro startIndex hRem
      rw [check_lambda_captures_from]
      apply succeedsWith_bind (slice_get_usize_spec captures startIndex)
      intro maybeCap hGetCap
      cases maybeCap with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos capturedLocal hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          have hGeLen := List.getElem?_eq_none_iff.mp hGetCap
          omega
      | some headLocal =>
          have hIdxLt : startIndex.val < captures.val.length :=
            list_index_lt_of_getElem?_some hGetCap
          have hNotMax : startIndex.val < Usize.max := lt_of_lt_of_le hIdxLt captures.property
          have hNextIdx : (UScalar.saturating_add startIndex 1#usize).val = startIndex.val + 1 :=
            saturating_add_one_val startIndex hNotMax
          apply succeedsWith_bind (slice_get_usize_spec locals headLocal)
          intro maybeLocalTy hGetLocalTy
          cases maybeLocalTy with
          | none =>
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | some headLocalTy =>
              apply succeedsWith_bind (ty_may_carry_effect_sound typePool poolWellFormed headLocalTy)
              intro mayCarry hEffectSpec
              cases mayCarry with
              | true =>
                  simp only [↓reduceIte]
                  apply succeedsWith_of_ok
                  intro hFalse; cases hFalse
              | false =>
                  simp only [Bool.false_eq_true, ↓reduceIte, saturating_add_usize_eq, bind_ok]
                  apply succeedsWith_mono
                    (inductiveHyp (UScalar.saturating_add startIndex 1#usize) (by omega))
                  intro restOk hRestSpec hTrue pos capturedLocal hGe hAt
                  by_cases hEqPos : pos = startIndex.val
                  · subst hEqPos
                    rw [hGetCap] at hAt
                    cases hAt
                    exact ⟨headLocalTy, hGetLocalTy, hEffectSpec rfl⟩
                  · exact hRestSpec hTrue pos capturedLocal (by omega) hAt

private theorem tys_equal_slice_sound (leftSlice rightSlice : Slice CoreTyId) :
    SucceedsWith (tys_equal_slice leftSlice rightSlice) fun areEqual =>
      areEqual = true → leftSlice.val = rightSlice.val := by
  unfold tys_equal_slice
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
  by_cases hLenEq : Slice.len leftSlice = Slice.len rightSlice
  · have hListLenEq : leftSlice.val.length = rightSlice.val.length := by
      have hVal := congrArg UScalar.val hLenEq
      simpa [Slice.len] using hVal
    simp only [hLenEq, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte]
    suffices ∀ (remaining : Nat) (startIndex : Std.Usize),
        leftSlice.val.length - startIndex.val = remaining →
        SucceedsWith (tys_equal_slice_from leftSlice rightSlice startIndex) fun areEqual =>
          areEqual = true →
          ∀ (pos : Nat), startIndex.val ≤ pos → leftSlice.val[pos]? = rightSlice.val[pos]? by
      apply succeedsWith_mono (this leftSlice.val.length 0#usize (by simp))
      intro areEqual hSpec hTrue
      apply List.ext_getElem?
      intro pos
      exact hSpec hTrue pos (Nat.zero_le _)
    intro remaining
    induction remaining with
    | zero =>
        intro startIndex hRem
        rw [tys_equal_slice_from]
        apply succeedsWith_bind (slice_get_usize_spec leftSlice startIndex)
        intro maybeLeft hGetLeft
        cases maybeLeft with
        | none =>
            apply succeedsWith_of_ok
            intro _ pos hGe
            have hLeftNone : leftSlice.val[pos]? = none := List.getElem?_eq_none (by omega)
            have hRightNone : rightSlice.val[pos]? = none := List.getElem?_eq_none (by omega)
            rw [hLeftNone, hRightNone]
        | some _ =>
            have hLt := list_index_lt_of_getElem?_some hGetLeft
            omega
    | succ prevRem inductiveHyp =>
        intro startIndex hRem
        rw [tys_equal_slice_from]
        apply succeedsWith_bind (slice_get_usize_spec leftSlice startIndex)
        intro maybeLeft hGetLeft
        cases maybeLeft with
        | none =>
            apply succeedsWith_of_ok
            intro _ pos hGe
            have hGeLen := List.getElem?_eq_none_iff.mp hGetLeft
            have hLeftNone : leftSlice.val[pos]? = none := List.getElem?_eq_none (by omega)
            have hRightNone : rightSlice.val[pos]? = none := List.getElem?_eq_none (by omega)
            rw [hLeftNone, hRightNone]
        | some leftTy =>
            have hIdxLt : startIndex.val < leftSlice.val.length :=
              list_index_lt_of_getElem?_some hGetLeft
            have hNotMax : startIndex.val < Usize.max := lt_of_lt_of_le hIdxLt leftSlice.property
            have hNextIdx : (UScalar.saturating_add startIndex 1#usize).val = startIndex.val + 1 :=
              saturating_add_one_val startIndex hNotMax
            apply succeedsWith_bind (slice_get_usize_spec rightSlice startIndex)
            intro maybeRight hGetRight
            cases maybeRight with
            | none =>
                apply succeedsWith_of_ok
                intro hFalse; cases hFalse
            | some rightTy =>
                dsimp only [CoreTyId.Insts.CoreCmpPartialEqCoreTyId.eq]
                rw [bind_ok]
                by_cases hTyEq : leftTy = rightTy
                · subst hTyEq
                  simp only [decide_true, ↓reduceIte, saturating_add_usize_eq, bind_ok]
                  apply succeedsWith_mono
                    (inductiveHyp (UScalar.saturating_add startIndex 1#usize) (by omega))
                  intro restEq hRestSpec hTrue pos hGe
                  by_cases hEqPos : pos = startIndex.val
                  · subst hEqPos; rw [hGetLeft, hGetRight]
                  · exact hRestSpec hTrue pos (by omega)
                · simp only [hTyEq, decide_false, Bool.false_eq_true, ↓reduceIte]
                  apply succeedsWith_of_ok
                  intro hFalse; cases hFalse
  · simp only [hLenEq, decide_false, Bool.false_eq_true, ↓reduceIte]
    apply succeedsWith_of_ok
    intro hFalse; cases hFalse

/-- **Concrete Call Signature Soundness** directly on the Hax-extracted Rust
    `check_call_signature`: whenever it returns `ok true`, the argument types match
    the parameter types identically and the return type equals `expectedRet`. -/
theorem check_call_signature_sound
    (paramTypes : Slice CoreTyId)
    (returnType : CoreTyId)
    (argTypes : Slice CoreTyId)
    (expectedReturn : CoreTyId) :
    SucceedsWith (check_call_signature paramTypes returnType argTypes expectedReturn)
      fun accepted =>
        accepted = true →
        returnType = expectedReturn ∧ paramTypes.val = argTypes.val := by
  unfold check_call_signature
  simp only [CoreTyId.Insts.CoreCmpPartialEqCoreTyId.eq, core.slice.Slice.len,
    rust_primitives.slice.slice_length, bind_ok]
  by_cases hRetEq : returnType = expectedReturn
  · subst hRetEq
    by_cases hLenEq : Slice.len paramTypes = Slice.len argTypes
    · simp only [hLenEq, decide_true, Bool.and_self, ↓reduceIte]
      apply succeedsWith_mono (tys_equal_slice_sound paramTypes argTypes)
      intro areEqual hEq hTrue
      exact ⟨trivial, hEq hTrue⟩
    · simp only [hLenEq, decide_true, decide_false, Bool.true_and, Bool.false_eq_true, ↓reduceIte]
      apply succeedsWith_of_ok
      intro hFalse; cases hFalse
  · simp only [hRetEq, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte]
    apply succeedsWith_of_ok
    intro hFalse; cases hFalse

/-- **Tail-Call Loop-Continue Soundness** directly on the Hax-extracted Rust
    `check_loop_continue`: whenever it returns `ok true`, the target entry index is
    strictly less than `entryCount` and every rebound argument type matches the
    enclosing loop's parameter types. -/
theorem check_loop_continue_sound
    (entryCount targetEntry : Std.Usize)
    (paramTypes argTypes : Slice CoreTyId) :
    SucceedsWith (check_loop_continue entryCount targetEntry paramTypes argTypes)
      fun accepted =>
        accepted = true →
        targetEntry.val < entryCount.val ∧ paramTypes.val = argTypes.val := by
  unfold check_loop_continue
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
  by_cases hLt : targetEntry < entryCount
  · have hLtVal : targetEntry.val < entryCount.val := hLt
    by_cases hLenEq : Slice.len paramTypes = Slice.len argTypes
    · simp only [hLt, hLenEq, decide_true, Bool.and_self, ↓reduceIte]
      apply succeedsWith_mono (tys_equal_slice_sound paramTypes argTypes)
      intro areEqual hEq hTrue
      exact ⟨hLtVal, hEq hTrue⟩
    · simp only [hLt, hLenEq, decide_true, decide_false, Bool.true_and, Bool.false_eq_true,
        ↓reduceIte]
      apply succeedsWith_of_ok
      intro hFalse; cases hFalse
  · simp only [hLt, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte]
    apply succeedsWith_of_ok
    intro hFalse; cases hFalse

/-! ## Section 3b: Pool Invariants, Type-List Checkers, and `check_core_expr` Soundness -/

theorem coreExprPool_get_spec (exprPool : CoreExprPool) (exprId : CoreExprId) :
    SucceedsWith (CoreExprPool.get exprPool exprId) fun maybeEntry =>
      match maybeEntry with
      | none => exprPool.entries.val[exprId.val]? = none
      | some storedEntry => exprPool.entries.val[exprId.val]? = some storedEntry := by
  unfold CoreExprPool.get
  rw [vec_deref_eq, bind_ok]
  apply succeedsWith_mono (slice_get_usize_spec (vecAsSlice exprPool.entries) exprId)
  intro maybeEntry hGet
  cases maybeEntry <;> simpa [vecAsSlice_val] using hGet

/-- Pushing a type node whose child handles are strictly smaller than the current pool length
    preserves `WellFormedTyPool` and allocates the new node at index `typePool.nodes.val.length`. -/
theorem coreTyPool_push_preserves_wf
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (node : CoreTyNode)
    (hChildren : TyNodeChildrenLt typePool.nodes.val.length node) :
    SucceedsWith (CoreTyPool.push typePool node) fun res =>
      res.1.val = typePool.nodes.val.length ∧
      res.2.nodes.val = typePool.nodes.val ++ [node] ∧
      WellFormedTyPool res.2 := by
  unfold CoreTyPool.push
  simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
  apply succeedsWith_bind (vec_push_succeeds typePool.nodes node)
  intro pushed hPushedVal
  apply succeedsWith_of_ok
  refine ⟨by simp [Slice.len], hPushedVal, ?_⟩
  refine ⟨fun parentIndex parentNode hLookup => ?_⟩
  rw [hPushedVal] at hLookup
  by_cases hLt : parentIndex < typePool.nodes.val.length
  · rw [List.getElem?_append_left hLt] at hLookup
    exact poolWellFormed.childrenSmaller parentIndex parentNode hLookup
  · by_cases hEq : parentIndex = typePool.nodes.val.length
    · subst hEq
      rw [List.getElem?_append_right (Nat.le_refl _)] at hLookup
      simp only [Nat.sub_self, List.getElem?_cons_zero, Option.some.injEq] at hLookup
      subst hLookup
      exact hChildren
    · have hGe : typePool.nodes.val.length + 1 ≤ parentIndex := by omega
      rw [List.getElem?_eq_none (by simp; omega)] at hLookup
      cases hLookup

/-- Pushing an expression node whose child handles are strictly smaller than the current pool length
    preserves `WellFormedExprPool` and allocates the new entry at index `exprPool.entries.val.length`. -/
theorem coreExprPool_push_preserves_wf
    (exprPool : CoreExprPool)
    (poolWellFormed : WellFormedExprPool exprPool)
    (node : CoreExprNode)
    (ty : CoreTyId)
    (hChildren : ExprNodeChildrenLt exprPool.entries.val.length node) :
    SucceedsWith (CoreExprPool.push exprPool node ty) fun res =>
      res.1.val = exprPool.entries.val.length ∧
      res.2.entries.val = exprPool.entries.val ++ [CoreExprEntry.mk node ty] ∧
      WellFormedExprPool res.2 := by
  unfold CoreExprPool.push
  simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
  apply succeedsWith_bind (vec_push_succeeds exprPool.entries (CoreExprEntry.mk node ty))
  intro pushed hPushedVal
  apply succeedsWith_of_ok
  refine ⟨by simp [Slice.len], hPushedVal, ?_⟩
  refine ⟨fun parentIndex parentEntry hLookup => ?_⟩
  rw [hPushedVal] at hLookup
  by_cases hLt : parentIndex < exprPool.entries.val.length
  · rw [List.getElem?_append_left hLt] at hLookup
    exact poolWellFormed.childrenSmaller parentIndex parentEntry hLookup
  · by_cases hEq : parentIndex = exprPool.entries.val.length
    · subst hEq
      rw [List.getElem?_append_right (Nat.le_refl _)] at hLookup
      simp only [Nat.sub_self, List.getElem?_cons_zero, Option.some.injEq] at hLookup
      subst hLookup
      exact hChildren
    · rw [List.getElem?_eq_none (by simp; omega)] at hLookup
      cases hLookup

/-- Soundness of Hax-extracted `all_concrete_tys`: when it returns `ok true`,
    every type handle at index `≥ startIndex` satisfies `IsConcreteType`. -/
theorem all_concrete_tys_sound
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (tys : Slice CoreTyId)
    (startIndex : Std.Usize) :
    SucceedsWith (all_concrete_tys typePool tys startIndex) fun allOk =>
      allOk = true → AllConcreteTysSpec typePool tys.val startIndex.val := by
  suffices ∀ (remaining : Nat) (curIdx : Std.Usize),
      tys.val.length - curIdx.val = remaining →
      SucceedsWith (all_concrete_tys typePool tys curIdx) fun allOk =>
        allOk = true → AllConcreteTysSpec typePool tys.val curIdx.val by
    exact this (tys.val.length - startIndex.val) startIndex rfl
  intro remaining
  induction remaining with
  | zero =>
      intro curIdx hRem
      rw [all_concrete_tys]
      apply succeedsWith_bind (slice_get_usize_spec tys curIdx)
      intro maybeTy hGetTy
      cases maybeTy with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos tyId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          omega
      | some _ =>
          have hLt := list_index_lt_of_getElem?_some hGetTy
          omega
  | succ prevRem inductiveHyp =>
      intro curIdx hRem
      rw [all_concrete_tys]
      apply succeedsWith_bind (slice_get_usize_spec tys curIdx)
      intro maybeTy hGetTy
      cases maybeTy with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos tyId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          have hGeLen := List.getElem?_eq_none_iff.mp hGetTy
          omega
      | some headTy =>
          have hIdxLt : curIdx.val < tys.val.length := list_index_lt_of_getElem?_some hGetTy
          have hNotMax : curIdx.val < Usize.max := lt_of_lt_of_le hIdxLt tys.property
          have hNextIdx : (UScalar.saturating_add curIdx 1#usize).val = curIdx.val + 1 :=
            saturating_add_one_val curIdx hNotMax
          apply succeedsWith_bind (is_concrete_ty_sound typePool poolWellFormed headTy)
          intro headOk hHeadSpec
          cases headOk with
          | false =>
              simp only [Bool.false_eq_true, ↓reduceIte]
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | true =>
              simp only [↓reduceIte, saturating_add_usize_eq, bind_ok]
              apply succeedsWith_mono (inductiveHyp (UScalar.saturating_add curIdx 1#usize) (by omega))
              intro restOk hRestSpec hTrue pos tyId hGe hAt
              by_cases hEqPos : pos = curIdx.val
              · subst hEqPos
                rw [hGetTy] at hAt
                cases hAt
                exact hHeadSpec rfl
              · exact hRestSpec hTrue pos tyId (by omega) hAt

/-- Soundness of Hax-extracted `any_may_carry_effect`: when it returns `ok false`,
    every type handle at index `≥ startIndex` satisfies `TypeEffectFree`. -/
theorem any_may_carry_effect_sound
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (tys : Slice CoreTyId)
    (startIndex : Std.Usize) :
    SucceedsWith (any_may_carry_effect typePool tys startIndex) fun hasEffect =>
      hasEffect = false → AnyMayCarryEffectSpec typePool tys.val startIndex.val := by
  suffices ∀ (remaining : Nat) (curIdx : Std.Usize),
      tys.val.length - curIdx.val = remaining →
      SucceedsWith (any_may_carry_effect typePool tys curIdx) fun hasEffect =>
        hasEffect = false → AnyMayCarryEffectSpec typePool tys.val curIdx.val by
    exact this (tys.val.length - startIndex.val) startIndex rfl
  intro remaining
  induction remaining with
  | zero =>
      intro curIdx hRem
      rw [any_may_carry_effect]
      apply succeedsWith_bind (slice_get_usize_spec tys curIdx)
      intro maybeTy hGetTy
      cases maybeTy with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos tyId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          omega
      | some _ =>
          have hLt := list_index_lt_of_getElem?_some hGetTy
          omega
  | succ prevRem inductiveHyp =>
      intro curIdx hRem
      rw [any_may_carry_effect]
      apply succeedsWith_bind (slice_get_usize_spec tys curIdx)
      intro maybeTy hGetTy
      cases maybeTy with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos tyId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          have hGeLen := List.getElem?_eq_none_iff.mp hGetTy
          omega
      | some headTy =>
          have hIdxLt : curIdx.val < tys.val.length := list_index_lt_of_getElem?_some hGetTy
          have hNotMax : curIdx.val < Usize.max := lt_of_lt_of_le hIdxLt tys.property
          have hNextIdx : (UScalar.saturating_add curIdx 1#usize).val = curIdx.val + 1 :=
            saturating_add_one_val curIdx hNotMax
          apply succeedsWith_bind (ty_may_carry_effect_sound typePool poolWellFormed headTy)
          intro headEffect hHeadSpec
          cases headEffect with
          | true =>
              simp only [↓reduceIte]
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | false =>
              simp only [Bool.false_eq_true, ↓reduceIte, saturating_add_usize_eq, bind_ok]
              apply succeedsWith_mono (inductiveHyp (UScalar.saturating_add curIdx 1#usize) (by omega))
              intro restEffect hRestSpec hFalse pos tyId hGe hAt
              by_cases hEqPos : pos = curIdx.val
              · subst hEqPos
                rw [hGetTy] at hAt
                cases hAt
                exact hHeadSpec rfl
              · exact hRestSpec hFalse pos tyId (by omega) hAt

/-- Soundness of Hax-extracted `concrete_check`: when `concreteOnly = true` and it returns
    `ok true`, `typeId` satisfies `IsConcreteType`. -/
theorem concrete_check_sound
    (typePool : CoreTyPool)
    (poolWellFormed : WellFormedTyPool typePool)
    (typeId : CoreTyId)
    (concreteOnly : Bool) :
    SucceedsWith (concrete_check typePool typeId concreteOnly) fun okFlag =>
      okFlag = true → (concreteOnly = true → IsConcreteType typePool typeId) := by
  unfold concrete_check
  cases concreteOnly with
  | false =>
      simp only [Bool.false_eq_true, ↓reduceIte]
      apply succeedsWith_of_ok
      intro _ hFalse; cases hFalse
  | true =>
      simp only [↓reduceIte]
      apply succeedsWith_mono (is_concrete_ty_sound typePool poolWellFormed typeId)
      intro isConcrete hSpec hTrue _
      exact hSpec hTrue

private theorem intKind_eq_spec (leftKind rightKind : IntKind) :
    SucceedsWith (IntKind.Insts.CoreCmpPartialEqIntKind.eq leftKind rightKind) fun eqFlag =>
      eqFlag = true → leftKind = rightKind := by
  cases leftKind <;> cases rightKind <;>
    simp [IntKind.Insts.CoreCmpPartialEqIntKind.eq, IntKind.read_discriminant] <;>
    apply succeedsWith_of_ok <;>
    simp

private theorem primType_eq_spec (leftPrim rightPrim : PrimType) :
    SucceedsWith (PrimType.Insts.CoreCmpPartialEqPrimType.eq leftPrim rightPrim) fun eqFlag =>
      eqFlag = true → leftPrim = rightPrim := by
  cases leftPrim <;> cases rightPrim
  all_goals
    try (rename_i lKind rKind; cases lKind <;> cases rKind)
  all_goals
    simp [PrimType.Insts.CoreCmpPartialEqPrimType.eq, PrimType.read_discriminant,
      IntKind.Insts.CoreCmpPartialEqIntKind.eq, IntKind.read_discriminant]
  all_goals
    apply succeedsWith_of_ok
  all_goals
    simp

private theorem vec_extend_from_slice_coreTyId_succeeds
    (destVec : alloc.vec.Vec CoreTyId) (sourceSlice : Slice CoreTyId) :
    SucceedsWith
      (alloc.vec.Vec.extend_from_slice CoreTyId.Insts.CoreCloneClone destVec sourceSlice)
      fun extended => extended.val = destVec.val ++ sourceSlice.val := by
  refine ⟨fun output eqExtend => ?_⟩
  unfold alloc.vec.Vec.extend_from_slice at eqExtend
  obtain ⟨extended, eqSeq, eqOut⟩ := rustm_std_bind_eq_ok eqExtend
  have hEq : extended = output := ok_value_inj eqOut
  subst hEq
  have mapCloneEq :
      ∀ (items : List CoreTyId),
        items.mapM CoreTyId.Insts.CoreCloneClone.clone = ok items := by
    intro items
    induction items with
    | nil => rfl
    | cons headItem restItems inductiveHyp =>
        simp [List.mapM_cons, CoreTyId.Insts.CoreCloneClone.clone,
          bind_tc_ok, inductiveHyp, pure]
  dsimp only [rust_primitives.sequence.seq_extend, CoreTyId.Insts.CoreCloneClone] at eqSeq
  rw [mapCloneEq, RustM.match.ok] at eqSeq
  dsimp only at eqSeq
  split at eqSeq
  · have hEq := ok_value_inj eqSeq
    rw [← hEq]
    exact slice_from_val _ _
  · have hCheck := congrArg Option.ofRustM eqSeq
    simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck

private theorem slice_get_range_zero_spec {Elem : Type _}
    (sliceValue : Slice Elem) (endIdx : Std.Usize) :
    SucceedsWith
      (core.slice.Slice.get
        (core.ops.range.RangeUsize.Insts.CoreSliceIndexSliceIndexSliceSlice Elem)
        sliceValue { start := 0#usize, «end» := endIdx })
      fun maybePrefix =>
        match maybePrefix with
        | none => sliceValue.val.length < endIdx.val
        | some prefixSlice =>
            endIdx.val ≤ sliceValue.val.length ∧
            prefixSlice.val = sliceValue.val.take endIdx.val := by
  refine ⟨fun output eqRange => ?_⟩
  simp only [core.slice.Slice.get,
    core.ops.range.RangeUsize.Insts.CoreSliceIndexSliceIndexSliceSlice.get,
    rust_primitives.slice.slice_length, bind_ok] at eqRange
  have hZeroLe : (0#usize) ≤ endIdx := by
    change (0#usize).val ≤ endIdx.val
    exact Nat.zero_le _
  by_cases hLeLen : endIdx ≤ Slice.len sliceValue
  · have hLeNat : endIdx.val ≤ sliceValue.val.length := by
      simpa [Slice.len] using hLeLen
    have hBounds : (0#usize).val ≤ endIdx.val ∧ endIdx.val ≤ sliceValue.val.length :=
      ⟨Nat.zero_le _, hLeNat⟩
    simp only [hZeroLe, hLeLen, ↓reduceIte,
      rust_primitives.slice.slice_slice, Slice.subslice] at eqRange
    split at eqRange
    · simp only [bind_ok] at eqRange
      have eqOut := ok_value_inj eqRange
      rw [← eqOut]
      refine ⟨hLeNat, ?_⟩
      rw [slice_from_val]
      have hZero : (0#usize).val = 0 := by decide
      simp [List.slice, hZero]
    · rename_i hNotBounds
      exact False.elim (hNotBounds hBounds)
  · have hGtNat : sliceValue.val.length < endIdx.val := by
      have hNot : ¬ (endIdx.val ≤ sliceValue.val.length) := by
        simpa [Slice.len] using hLeLen
      omega
    simp only [hZeroLe, hLeLen, ↓reduceIte] at eqRange
    have eqOut : (none : Option (Slice Elem)) = output := ok_value_inj eqRange
    rw [← eqOut]
    exact hGtNat

private theorem check_expr_list_step_sound
    (typePool : CoreTyPool)
    (exprPool : CoreExprPool)
    (funcs : Slice CoreFuncSig)
    (locals : Slice CoreTyId)
    (loopCtx : core.option.Option LoopContext)
    (exprs : Slice CoreExprId)
    (expectedTys : Slice CoreTyId)
    (startIndex : Std.Usize)
    (concreteOnly : Bool)
    (hElemSound : ∀ (exprId : CoreExprId), exprId ∈ exprs.val → ∀ (expectedTy : CoreTyId),
      SucceedsWith
        (check_core_expr typePool exprPool funcs locals loopCtx exprId expectedTy concreteOnly)
        fun accepted =>
          accepted = true →
          CoreExprWellTyped typePool exprPool funcs.val locals.val loopCtx exprId expectedTy concreteOnly) :
    SucceedsWith
      (check_expr_list typePool exprPool funcs locals loopCtx exprs expectedTys startIndex concreteOnly)
      fun accepted =>
        accepted = true →
        CheckExprListSpec typePool exprPool funcs.val locals.val loopCtx
          exprs.val expectedTys.val startIndex.val concreteOnly := by
  suffices ∀ (remaining : Nat) (curIdx : Std.Usize),
      exprs.val.length - curIdx.val = remaining →
      SucceedsWith
        (check_expr_list typePool exprPool funcs locals loopCtx exprs expectedTys curIdx concreteOnly)
        fun accepted =>
          accepted = true →
          CheckExprListSpec typePool exprPool funcs.val locals.val loopCtx
            exprs.val expectedTys.val curIdx.val concreteOnly by
    exact this (exprs.val.length - startIndex.val) startIndex rfl
  intro remaining
  induction remaining with
  | zero =>
      intro curIdx hRem
      rw [check_expr_list]
      apply succeedsWith_bind (slice_get_usize_spec exprs curIdx)
      intro maybeExpr hGetExpr
      cases maybeExpr with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos exprId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          omega
      | some _ =>
          have hLt := list_index_lt_of_getElem?_some hGetExpr
          omega
  | succ prevRem inductiveHyp =>
      intro curIdx hRem
      rw [check_expr_list]
      apply succeedsWith_bind (slice_get_usize_spec exprs curIdx)
      intro maybeExpr hGetExpr
      cases maybeExpr with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos exprId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          have hGeLen := List.getElem?_eq_none_iff.mp hGetExpr
          omega
      | some headExpr =>
          have hIdxLt : curIdx.val < exprs.val.length := list_index_lt_of_getElem?_some hGetExpr
          have hNotMax : curIdx.val < Usize.max := lt_of_lt_of_le hIdxLt exprs.property
          have hNextIdx : (UScalar.saturating_add curIdx 1#usize).val = curIdx.val + 1 :=
            saturating_add_one_val curIdx hNotMax
          apply succeedsWith_bind (slice_get_usize_spec expectedTys curIdx)
          intro maybeTy hGetTy
          cases maybeTy with
          | none =>
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | some headTy =>
              have hHeadMem : headExpr ∈ exprs.val := List.mem_of_getElem? hGetExpr
              apply succeedsWith_bind (hElemSound headExpr hHeadMem headTy)
              intro headOk hHeadSpec
              cases headOk with
              | false =>
                  simp only [Bool.false_eq_true, ↓reduceIte]
                  apply succeedsWith_of_ok
                  intro hFalse; cases hFalse
              | true =>
                  simp only [↓reduceIte, saturating_add_usize_eq, bind_ok]
                  apply succeedsWith_mono (inductiveHyp (UScalar.saturating_add curIdx 1#usize) (by omega))
                  intro restOk hRestSpec hTrue pos exprId hGe hAt
                  by_cases hEqPos : pos = curIdx.val
                  · subst hEqPos
                    rw [hGetExpr] at hAt
                    cases hAt
                    exact ⟨headTy, hGetTy, hHeadSpec rfl⟩
                  · exact hRestSpec hTrue pos exprId (by omega) hAt

private theorem check_same_ty_list_step_sound
    (typePool : CoreTyPool)
    (exprPool : CoreExprPool)
    (funcs : Slice CoreFuncSig)
    (locals : Slice CoreTyId)
    (loopCtx : core.option.Option LoopContext)
    (exprs : Slice CoreExprId)
    (expectedTy : CoreTyId)
    (startIndex : Std.Usize)
    (concreteOnly : Bool)
    (hElemSound : ∀ (exprId : CoreExprId), exprId ∈ exprs.val →
      SucceedsWith
        (check_core_expr typePool exprPool funcs locals loopCtx exprId expectedTy concreteOnly)
        fun accepted =>
          accepted = true →
          CoreExprWellTyped typePool exprPool funcs.val locals.val loopCtx exprId expectedTy concreteOnly) :
    SucceedsWith
      (check_same_ty_list typePool exprPool funcs locals loopCtx exprs expectedTy startIndex concreteOnly)
      fun accepted =>
        accepted = true →
        CheckSameTyListSpec typePool exprPool funcs.val locals.val loopCtx
          exprs.val expectedTy startIndex.val concreteOnly := by
  suffices ∀ (remaining : Nat) (curIdx : Std.Usize),
      exprs.val.length - curIdx.val = remaining →
      SucceedsWith
        (check_same_ty_list typePool exprPool funcs locals loopCtx exprs expectedTy curIdx concreteOnly)
        fun accepted =>
          accepted = true →
          CheckSameTyListSpec typePool exprPool funcs.val locals.val loopCtx
            exprs.val expectedTy curIdx.val concreteOnly by
    exact this (exprs.val.length - startIndex.val) startIndex rfl
  intro remaining
  induction remaining with
  | zero =>
      intro curIdx hRem
      rw [check_same_ty_list]
      apply succeedsWith_bind (slice_get_usize_spec exprs curIdx)
      intro maybeExpr hGetExpr
      cases maybeExpr with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos exprId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          omega
      | some _ =>
          have hLt := list_index_lt_of_getElem?_some hGetExpr
          omega
  | succ prevRem inductiveHyp =>
      intro curIdx hRem
      rw [check_same_ty_list]
      apply succeedsWith_bind (slice_get_usize_spec exprs curIdx)
      intro maybeExpr hGetExpr
      cases maybeExpr with
      | none =>
          apply succeedsWith_of_ok
          intro _ pos exprId hGe hAt
          have hLt := list_index_lt_of_getElem?_some hAt
          have hGeLen := List.getElem?_eq_none_iff.mp hGetExpr
          omega
      | some headExpr =>
          have hIdxLt : curIdx.val < exprs.val.length := list_index_lt_of_getElem?_some hGetExpr
          have hNotMax : curIdx.val < Usize.max := lt_of_lt_of_le hIdxLt exprs.property
          have hNextIdx : (UScalar.saturating_add curIdx 1#usize).val = curIdx.val + 1 :=
            saturating_add_one_val curIdx hNotMax
          have hHeadMem : headExpr ∈ exprs.val := List.mem_of_getElem? hGetExpr
          apply succeedsWith_bind (hElemSound headExpr hHeadMem)
          intro headOk hHeadSpec
          cases headOk with
          | false =>
              simp only [Bool.false_eq_true, ↓reduceIte]
              apply succeedsWith_of_ok
              intro hFalse; cases hFalse
          | true =>
              simp only [↓reduceIte, saturating_add_usize_eq, bind_ok]
              apply succeedsWith_mono (inductiveHyp (UScalar.saturating_add curIdx 1#usize) (by omega))
              intro restOk hRestSpec hTrue pos exprId hGe hAt
              by_cases hEqPos : pos = curIdx.val
              · subst hEqPos
                rw [hGetExpr] at hAt
                cases hAt
                exact hHeadSpec rfl
              · exact hRestSpec hTrue pos exprId (by omega) hAt

/-- **Headline Core-Expression Type-Certificate Soundness Theorem** directly on the
    Hax-extracted Rust `check_core_expr`: whenever it returns `ok true` on well-formed
    type and expression pools, the expression satisfies `CoreExprWellTyped` across all
    15 `CoreExprNode` variants (including concreteness, integer ranges, primitive ops,
    effect-free lambda captures, direct/indirect calls, and `Loop`/`Continue`). -/
theorem check_core_expr_sound
    (typePool : CoreTyPool)
    (tyPoolWF : WellFormedTyPool typePool)
    (exprPool : CoreExprPool)
    (exprPoolWF : WellFormedExprPool exprPool)
    (funcs : Slice CoreFuncSig)
    (locals : Slice CoreTyId)
    (loopCtx : core.option.Option LoopContext)
    (exprId : CoreExprId)
    (expectedTy : CoreTyId)
    (concreteOnly : Bool) :
    SucceedsWith
      (check_core_expr typePool exprPool funcs locals loopCtx exprId expectedTy concreteOnly)
      fun accepted =>
        accepted = true →
        CoreExprWellTyped typePool exprPool funcs.val locals.val loopCtx exprId expectedTy concreteOnly := by
  suffices ∀ (bound : Nat) (curLocals : Slice CoreTyId)
      (curLoopCtx : core.option.Option LoopContext)
      (curExprId : CoreExprId) (curExpectedTy : CoreTyId),
      curExprId.val = bound →
      SucceedsWith
        (check_core_expr typePool exprPool funcs curLocals curLoopCtx curExprId curExpectedTy concreteOnly)
        fun accepted =>
          accepted = true →
          CoreExprWellTyped typePool exprPool funcs.val curLocals.val curLoopCtx
            curExprId curExpectedTy concreteOnly by
    exact this exprId.val locals loopCtx exprId expectedTy rfl
  intro bound
  induction bound using Nat.strong_induction_on with
  | h bound inductiveHyp =>
      intro curLocals curLoopCtx curExprId curExpectedTy eqBound
      rw [check_core_expr]
      apply succeedsWith_bind (coreExprPool_get_spec exprPool curExprId)
      intro maybeEntry hLookupExpr
      cases maybeEntry with
      | none =>
          apply succeedsWith_of_ok
          intro hFalse; cases hFalse
      | some entry =>
          dsimp only [CoreTyId.Insts.CoreCmpPartialEqCoreTyId.eq]
          rw [bind_ok]
          by_cases hTyEq : entry.ty = curExpectedTy
          · simp only [hTyEq, decide_true, ↓reduceIte]
            apply succeedsWith_bind (coreTyPool_get_spec typePool curExpectedTy)
            intro maybeTyNode hLookupTyExp
            cases maybeTyNode with
            | none =>
                apply succeedsWith_of_ok
                intro hFalse; cases hFalse
            | some tyNode =>
                apply succeedsWith_bind (concrete_check_sound typePool tyPoolWF curExpectedTy concreteOnly)
                intro concOk hConcSpec
                cases concOk with
                | false =>
                    simp only [Bool.false_eq_true, ↓reduceIte]
                    apply succeedsWith_of_ok
                    intro hFalse; cases hFalse
                | true =>
                    simp only [↓reduceIte]
                    have hConc : concreteOnly = true → IsConcreteType typePool curExpectedTy :=
                      hConcSpec rfl
                    have hChildren := exprPoolWF.childrenSmaller curExprId.val entry hLookupExpr
                    cases hNode : entry.node with
                    | Unit =>
                        have hEntryEq : entry = { node := CoreExprNode.Unit, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        cases tyNode with
                        | Unit =>
                            apply succeedsWith_of_ok
                            intro _
                            exact CoreExprWellTyped.unit hLookupExpr hLookupTyExp hConc
                        | Prim _ | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                    | BoolLit flag =>
                        have hEntryEq : entry = { node := CoreExprNode.BoolLit flag, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        cases tyNode with
                        | Prim pt =>
                            cases pt with
                            | Boolean =>
                                apply succeedsWith_of_ok
                                intro _
                                exact CoreExprWellTyped.boolLit flag hLookupExpr hLookupTyExp hConc
                            | Int _ | F32 | F64 | Char | Str | Template =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                        | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                    | IntLit lowWord highWord isNeg kind =>
                        have hEntryEq : entry = { node := CoreExprNode.IntLit lowWord highWord isNeg kind, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        cases tyNode with
                        | Prim pt =>
                            cases pt with
                            | Int tyKind =>
                                apply succeedsWith_bind (intKind_eq_spec tyKind kind)
                                intro kindEq hKindEq
                                cases kindEq with
                                | false =>
                                    simp only [Bool.false_eq_true, ↓reduceIte]
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                                | true =>
                                    simp only [↓reduceIte]
                                    have hEqK : tyKind = kind := hKindEq rfl
                                    subst hEqK
                                    apply succeedsWith_mono (int_fits_kind_iff_in_range lowWord highWord isNeg tyKind)
                                    intro fits hFitsIff hTrue
                                    exact CoreExprWellTyped.intLit lowWord highWord isNeg tyKind
                                      hLookupExpr hLookupTyExp hConc (hFitsIff.mp hTrue)
                            | Boolean | F32 | F64 | Char | Str | Template =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                        | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                    | Local localIdx =>
                        have hEntryEq : entry = { node := CoreExprNode.Local localIdx, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        apply succeedsWith_bind (slice_get_usize_spec curLocals localIdx)
                        intro maybeLocalTy hGetLocal
                        cases maybeLocalTy with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some localTy =>
                            dsimp only [CoreTyId.Insts.CoreCmpPartialEqCoreTyId.eq]
                            apply succeedsWith_of_ok
                            intro hEqBool
                            have hEqLocal : localTy = curExpectedTy := by
                              simpa using hEqBool
                            subst hEqLocal
                            exact CoreExprWellTyped.localVar localIdx tyNode hLookupExpr hLookupTyExp hConc hGetLocal
                    | Tuple elemExprs =>
                        have hEntryEq : entry = { node := CoreExprNode.Tuple elemExprs, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        cases tyNode with
                        | Tuple elemTys =>
                            simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
                            by_cases hLenEq : Slice.len elemExprs = Slice.len elemTys
                            · have hListLenEq : elemExprs.val.length = elemTys.val.length := by
                                have hVal := congrArg UScalar.val hLenEq
                                simpa [Slice.len] using hVal
                              simp only [hLenEq, ↓reduceIte, vec_deref_eq, bind_ok]
                              apply succeedsWith_mono
                                (check_expr_list_step_sound typePool exprPool funcs curLocals curLoopCtx
                                  (vecAsSlice elemExprs) (vecAsSlice elemTys) 0#usize concreteOnly
                                  (fun elemExpr hMem elemTy =>
                                    inductiveHyp elemExpr.val (by rw [← eqBound]; exact hChildren elemExpr hMem)
                                      curLocals curLoopCtx elemExpr elemTy rfl))
                              intro listOk hListSpec hTrue
                              refine CoreExprWellTyped.tuple elemExprs elemTys hLookupExpr hLookupTyExp
                                hConc hListLenEq ?_
                              intro pos elemExpr elemTy hAtExpr hAtTy
                              obtain ⟨tyFound, hAtFound, hWT⟩ := hListSpec hTrue pos elemExpr (Nat.zero_le _) hAtExpr
                              rw [vecAsSlice_val, hAtTy] at hAtFound
                              cases hAtFound
                              exact hWT
                            · simp only [hLenEq, ↓reduceIte]
                              apply succeedsWith_of_ok
                              intro hFalse; cases hFalse
                        | Unit | Prim _ | Array _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                    | TupleIndex baseExpr fieldIdx =>
                        have hEntryEq : entry = { node := CoreExprNode.TupleIndex baseExpr fieldIdx, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (coreExprPool_get_spec exprPool baseExpr)
                        intro maybeBase hGetBase
                        cases maybeBase with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some baseEntry =>
                            apply succeedsWith_bind (coreTyPool_get_spec typePool baseEntry.ty)
                            intro maybeBaseTy hGetBaseTy
                            cases maybeBaseTy with
                            | none =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                            | some baseTyNode =>
                                cases baseTyNode with
                                | Tuple elemTys =>
                                    dsimp only
                                    rw [vec_deref_eq, bind_ok]
                                    apply succeedsWith_bind (slice_get_usize_spec (vecAsSlice elemTys) fieldIdx)
                                    intro maybeFieldTy hGetField
                                    cases maybeFieldTy with
                                    | none =>
                                        apply succeedsWith_of_ok
                                        intro hFalse; cases hFalse
                                    | some fieldTy =>
                                        dsimp only [CoreTyId.Insts.CoreCmpPartialEqCoreTyId.eq]
                                        rw [bind_ok]
                                        by_cases hFieldEq : fieldTy = curExpectedTy
                                        · subst hFieldEq
                                          simp only [decide_true, ↓reduceIte]
                                          have hBaseLt : baseExpr.val < bound := by rw [← eqBound]; exact hChildren
                                          apply succeedsWith_mono
                                            (inductiveHyp baseExpr.val hBaseLt curLocals curLoopCtx baseExpr baseEntry.ty rfl)
                                          intro baseOk hBaseSpec hTrue
                                          exact CoreExprWellTyped.tupleIndex baseExpr fieldIdx baseEntry elemTys tyNode
                                            hLookupExpr hLookupTyExp hConc hGetBase hGetBaseTy
                                            (by simpa [vecAsSlice_val] using hGetField) (hBaseSpec hTrue)
                                        · simp only [hFieldEq, decide_false, Bool.false_eq_true, ↓reduceIte]
                                          apply succeedsWith_of_ok
                                          intro hFalse; cases hFalse
                                | Unit | Prim _ | Array _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                    | If condExpr thenExpr elseExpr =>
                        have hEntryEq : entry = { node := CoreExprNode.If condExpr thenExpr elseExpr, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (coreExprPool_get_spec exprPool condExpr)
                        intro maybeCond hGetCond
                        cases maybeCond with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some condEntry =>
                            apply succeedsWith_bind (coreTyPool_get_spec typePool condEntry.ty)
                            intro maybeCondTy hGetCondTy
                            cases maybeCondTy with
                            | none =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                            | some condTyNode =>
                                cases condTyNode with
                                | Prim condPrim =>
                                    cases condPrim with
                                    | Boolean =>
                                        have hCondLt : condExpr.val < bound := by rw [← eqBound]; exact hChildren.1
                                        have hThenLt : thenExpr.val < bound := by rw [← eqBound]; exact hChildren.2.1
                                        have hElseLt : elseExpr.val < bound := by rw [← eqBound]; exact hChildren.2.2
                                        apply succeedsWith_bind
                                          (inductiveHyp condExpr.val hCondLt curLocals curLoopCtx condExpr condEntry.ty rfl)
                                        intro condOk hCondSpec
                                        cases condOk with
                                        | false =>
                                            simp only [Bool.false_eq_true, ↓reduceIte]
                                            apply succeedsWith_of_ok
                                            intro hFalse; cases hFalse
                                        | true =>
                                            simp only [↓reduceIte]
                                            apply succeedsWith_bind
                                              (inductiveHyp thenExpr.val hThenLt curLocals curLoopCtx thenExpr curExpectedTy rfl)
                                            intro thenOk hThenSpec
                                            cases thenOk with
                                            | false =>
                                                simp only [Bool.false_eq_true, ↓reduceIte]
                                                apply succeedsWith_of_ok
                                                intro hFalse; cases hFalse
                                            | true =>
                                                simp only [↓reduceIte]
                                                apply succeedsWith_mono
                                                  (inductiveHyp elseExpr.val hElseLt curLocals curLoopCtx elseExpr curExpectedTy rfl)
                                                intro elseOk hElseSpec hTrue
                                                exact CoreExprWellTyped.ifExpr condExpr thenExpr elseExpr condEntry tyNode
                                                  hLookupExpr hLookupTyExp hConc hGetCond hGetCondTy
                                                  (hCondSpec rfl) (hThenSpec rfl) (hElseSpec hTrue)
                                    | Int _ | F32 | F64 | Char | Str | Template =>
                                        apply succeedsWith_of_ok
                                        intro hFalse; cases hFalse
                                | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                    | Let valueExpr bodyExpr =>
                        have hEntryEq : entry = { node := CoreExprNode.Let valueExpr bodyExpr, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (coreExprPool_get_spec exprPool valueExpr)
                        intro maybeVal hGetVal
                        cases maybeVal with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some valEntry =>
                            have hValLt : valueExpr.val < bound := by rw [← eqBound]; exact hChildren.1
                            have hBodyLt : bodyExpr.val < bound := by rw [← eqBound]; exact hChildren.2
                            apply succeedsWith_bind
                              (inductiveHyp valueExpr.val hValLt curLocals curLoopCtx valueExpr valEntry.ty rfl)
                            intro valOk hValSpec
                            cases valOk with
                            | false =>
                                simp only [Bool.false_eq_true, ↓reduceIte]
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                            | true =>
                                simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length,
                                  saturating_add_usize_eq, vec_with_capacity_eq, bind_ok]
                                apply succeedsWith_bind
                                  (vec_extend_from_slice_coreTyId_succeeds (emptyVec CoreTyId) curLocals)
                                intro ext1 hExt1
                                apply succeedsWith_bind (vec_push_succeeds ext1 valEntry.ty)
                                intro ext2 hExt2
                                rw [vec_deref_eq, bind_ok]
                                apply succeedsWith_mono
                                  (inductiveHyp bodyExpr.val hBodyLt (vecAsSlice ext2) curLoopCtx bodyExpr curExpectedTy rfl)
                                intro bodyOk hBodySpec hTrue
                                have hExtVal : (vecAsSlice ext2).val = curLocals.val ++ [valEntry.ty] := by
                                  simp [vecAsSlice_val, hExt2, hExt1]
                                have hBodyWT := hBodySpec hTrue
                                rw [hExtVal] at hBodyWT
                                exact CoreExprWellTyped.letExpr valueExpr bodyExpr valEntry tyNode
                                  hLookupExpr hLookupTyExp hConc hGetVal (hValSpec rfl) hBodyWT
                    | PrimBin op operandPrim lhsExpr rhsExpr =>
                        have hEntryEq : entry = { node := CoreExprNode.PrimBin op operandPrim lhsExpr rhsExpr, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (prim_binop_result_sound op operandPrim)
                        intro maybeResPrim hBinValid
                        cases maybeResPrim with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some resultPrim =>
                            cases tyNode with
                            | Prim expectedPrim =>
                                apply succeedsWith_bind (primType_eq_spec expectedPrim resultPrim)
                                intro primEq hPrimEq
                                cases primEq with
                                | false =>
                                    simp only [Bool.false_eq_true, ↓reduceIte]
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                                | true =>
                                    simp only [↓reduceIte]
                                    have hEqP : expectedPrim = resultPrim := hPrimEq rfl
                                    subst hEqP
                                    apply succeedsWith_bind (coreExprPool_get_spec exprPool lhsExpr)
                                    intro maybeLhs hGetLhs
                                    cases maybeLhs with
                                    | none =>
                                        apply succeedsWith_of_ok
                                        intro hFalse; cases hFalse
                                    | some lhsEntry =>
                                        apply succeedsWith_bind (coreTyPool_get_spec typePool lhsEntry.ty)
                                        intro maybeLhsTy hGetLhsTy
                                        cases maybeLhsTy with
                                        | none =>
                                            apply succeedsWith_of_ok
                                            intro hFalse; cases hFalse
                                        | some lhsTyNode =>
                                            cases lhsTyNode with
                                            | Prim lhsPrim =>
                                                apply succeedsWith_bind (primType_eq_spec lhsPrim operandPrim)
                                                intro lhsPrimEq hLhsPrimEq
                                                cases lhsPrimEq with
                                                | false =>
                                                    simp only [Bool.false_eq_true, ↓reduceIte]
                                                    apply succeedsWith_of_ok
                                                    intro hFalse; cases hFalse
                                                | true =>
                                                    simp only [↓reduceIte]
                                                    have hEqL : lhsPrim = operandPrim := hLhsPrimEq rfl
                                                    subst hEqL
                                                    have hLhsLt : lhsExpr.val < bound := by rw [← eqBound]; exact hChildren.1
                                                    have hRhsLt : rhsExpr.val < bound := by rw [← eqBound]; exact hChildren.2
                                                    apply succeedsWith_bind
                                                      (inductiveHyp lhsExpr.val hLhsLt curLocals curLoopCtx lhsExpr lhsEntry.ty rfl)
                                                    intro lhsOk hLhsSpec
                                                    cases lhsOk with
                                                    | false =>
                                                        simp only [Bool.false_eq_true, ↓reduceIte]
                                                        apply succeedsWith_of_ok
                                                        intro hFalse; cases hFalse
                                                    | true =>
                                                        simp only [↓reduceIte]
                                                        apply succeedsWith_mono
                                                          (inductiveHyp rhsExpr.val hRhsLt curLocals curLoopCtx rhsExpr lhsEntry.ty rfl)
                                                        intro rhsOk hRhsSpec hTrue
                                                        exact CoreExprWellTyped.primBin op lhsPrim expectedPrim lhsExpr rhsExpr lhsEntry
                                                          hLookupExpr hLookupTyExp hConc hBinValid hGetLhs hGetLhsTy
                                                          (hLhsSpec rfl) (hRhsSpec hTrue)
                                            | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                                                apply succeedsWith_of_ok
                                                intro hFalse; cases hFalse
                            | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                    | PrimUn op operandPrim argExpr =>
                        have hEntryEq : entry = { node := CoreExprNode.PrimUn op operandPrim argExpr, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (prim_unop_result_sound op operandPrim)
                        intro maybeResPrim hUnValid
                        cases maybeResPrim with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some resultPrim =>
                            cases tyNode with
                            | Prim expectedPrim =>
                                apply succeedsWith_bind (primType_eq_spec expectedPrim resultPrim)
                                intro primEq hPrimEq
                                cases primEq with
                                | false =>
                                    simp only [Bool.false_eq_true, ↓reduceIte]
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                                | true =>
                                    simp only [↓reduceIte]
                                    have hEqP : expectedPrim = resultPrim := hPrimEq rfl
                                    subst hEqP
                                    apply succeedsWith_bind (coreExprPool_get_spec exprPool argExpr)
                                    intro maybeArg hGetArg
                                    cases maybeArg with
                                    | none =>
                                        apply succeedsWith_of_ok
                                        intro hFalse; cases hFalse
                                    | some argEntry =>
                                        apply succeedsWith_bind (coreTyPool_get_spec typePool argEntry.ty)
                                        intro maybeArgTy hGetArgTy
                                        cases maybeArgTy with
                                        | none =>
                                            apply succeedsWith_of_ok
                                            intro hFalse; cases hFalse
                                        | some argTyNode =>
                                            cases argTyNode with
                                            | Prim argPrim =>
                                                apply succeedsWith_bind (primType_eq_spec argPrim operandPrim)
                                                intro argPrimEq hArgPrimEq
                                                cases argPrimEq with
                                                | false =>
                                                    simp only [Bool.false_eq_true, ↓reduceIte]
                                                    apply succeedsWith_of_ok
                                                    intro hFalse; cases hFalse
                                                | true =>
                                                    simp only [↓reduceIte]
                                                    have hEqA : argPrim = operandPrim := hArgPrimEq rfl
                                                    subst hEqA
                                                    have hArgLt : argExpr.val < bound := by rw [← eqBound]; exact hChildren
                                                    apply succeedsWith_mono
                                                      (inductiveHyp argExpr.val hArgLt curLocals curLoopCtx argExpr argEntry.ty rfl)
                                                    intro argOk hArgSpec hTrue
                                                    exact CoreExprWellTyped.primUn op argPrim expectedPrim argExpr argEntry
                                                      hLookupExpr hLookupTyExp hConc hUnValid hGetArg hGetArgTy
                                                      (hArgSpec hTrue)
                                            | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                                                apply succeedsWith_of_ok
                                                intro hFalse; cases hFalse
                            | Unit | Array _ | Tuple _ | FnTy _ _ | Nominal _ | Ctx _ | Param _ =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                    | Lambda paramTy retTy captures bodyExpr =>
                        have hEntryEq : entry = { node := CoreExprNode.Lambda paramTy retTy captures bodyExpr, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        cases tyNode with
                        | FnTy fnParams fnRet =>
                            simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
                            by_cases hCond : Slice.len fnParams = 1#usize ∧ fnRet = retTy
                            · rcases hCond with ⟨hLen1, hRetEq⟩
                              subst hRetEq
                              have hListLen1 : fnParams.val.length = 1 := by
                                have hVal := congrArg UScalar.val hLen1
                                have hOne : (1#usize).val = 1 := by decide
                                simpa [Slice.len, hOne] using hVal
                              simp only [hLen1, decide_true, Bool.and_self, ↓reduceIte, vec_deref_eq, bind_ok]
                              apply succeedsWith_bind (slice_first_spec (vecAsSlice fnParams))
                              intro maybeFirst hFirst
                              cases maybeFirst with
                              | none =>
                                  apply succeedsWith_of_ok
                                  intro hFalse; cases hFalse
                              | some firstParam =>
                                  by_cases hFirstEq : firstParam = paramTy
                                  · subst hFirstEq
                                    simp only [decide_true, ↓reduceIte]
                                    obtain ⟨tailParams, hParamsEq⟩ := hFirst
                                    rw [vecAsSlice_val] at hParamsEq
                                    have hTailNil : tailParams = [] := by
                                      rw [hParamsEq] at hListLen1
                                      simpa using hListLen1
                                    have hParamsSingleton : fnParams.val = [firstParam] := by
                                      simpa [hTailNil] using hParamsEq
                                    apply succeedsWith_bind
                                      (check_lambda_captures_sound typePool tyPoolWF curLocals (vecAsSlice captures))
                                    intro capOk hCapSpec
                                    cases capOk with
                                    | false =>
                                        simp only [Bool.false_eq_true, ↓reduceIte]
                                        apply succeedsWith_of_ok
                                        intro hFalse; cases hFalse
                                    | true =>
                                        simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length,
                                          saturating_add_usize_eq, vec_with_capacity_eq, bind_ok]
                                        apply succeedsWith_bind
                                          (vec_extend_from_slice_coreTyId_succeeds (emptyVec CoreTyId) curLocals)
                                        intro ext1 hExt1
                                        apply succeedsWith_bind (vec_push_succeeds ext1 firstParam)
                                        intro ext2 hExt2
                                        have hBodyLt : bodyExpr.val < bound := by rw [← eqBound]; exact hChildren
                                        apply succeedsWith_mono
                                          (inductiveHyp bodyExpr.val hBodyLt (vecAsSlice ext2)
                                            core.option.Option.None bodyExpr fnRet rfl)
                                        intro bodyOk hBodySpec hTrue
                                        have hExtVal : (vecAsSlice ext2).val = curLocals.val ++ [firstParam] := by
                                          simp [vecAsSlice_val, hExt2, hExt1]
                                        have hBodyWT := hBodySpec hTrue
                                        rw [hExtVal] at hBodyWT
                                        exact CoreExprWellTyped.lambda firstParam fnRet captures bodyExpr fnParams
                                          hLookupExpr hLookupTyExp hConc hParamsSingleton
                                          (by simpa [vecAsSlice_val] using hCapSpec rfl) hBodyWT
                                  · simp only [hFirstEq, decide_false, Bool.false_eq_true, ↓reduceIte]
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                            · have hCondFalse : ((decide (Slice.len fnParams = 1#usize)) && (decide (fnRet = retTy))) = false := by
                                cases h1 : decide (Slice.len fnParams = 1#usize) <;>
                                cases h2 : decide (fnRet = retTy) <;>
                                simp_all
                              simp only [hCondFalse, Bool.false_eq_true, ↓reduceIte]
                              apply succeedsWith_of_ok
                              intro hFalse; cases hFalse
                        | Unit | Prim _ | Array _ | Tuple _ | Nominal _ | Ctx _ | Param _ =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                    | CallValue calleeExpr argExpr =>
                        have hEntryEq : entry = { node := CoreExprNode.CallValue calleeExpr argExpr, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (coreExprPool_get_spec exprPool calleeExpr)
                        intro maybeCallee hGetCallee
                        cases maybeCallee with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some calleeEntry =>
                            apply succeedsWith_bind (coreTyPool_get_spec typePool calleeEntry.ty)
                            intro maybeCalleeTy hGetCalleeTy
                            cases maybeCalleeTy with
                            | none =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                            | some calleeTyNode =>
                                cases calleeTyNode with
                                | FnTy fnParams fnRet =>
                                    simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
                                    by_cases hCond : Slice.len fnParams = 1#usize ∧ fnRet = curExpectedTy
                                    · rcases hCond with ⟨hLen1, hRetEq⟩
                                      subst hRetEq
                                      have hListLen1 : fnParams.val.length = 1 := by
                                        have hVal := congrArg UScalar.val hLen1
                                        have hOne : (1#usize).val = 1 := by decide
                                        simpa [Slice.len, hOne] using hVal
                                      simp only [hLen1, decide_true, Bool.and_self, ↓reduceIte, vec_deref_eq, bind_ok]
                                      apply succeedsWith_bind (slice_first_spec (vecAsSlice fnParams))
                                      intro maybeFirst hFirst
                                      cases maybeFirst with
                                      | none =>
                                          apply succeedsWith_of_ok
                                          intro hFalse; cases hFalse
                                      | some paramTy =>
                                          obtain ⟨tailParams, hParamsEq⟩ := hFirst
                                          rw [vecAsSlice_val] at hParamsEq
                                          have hTailNil : tailParams = [] := by
                                            rw [hParamsEq] at hListLen1
                                            simpa using hListLen1
                                          have hParamsSingleton : fnParams.val = [paramTy] := by
                                            simpa [hTailNil] using hParamsEq
                                          have hCalleeLt : calleeExpr.val < bound := by rw [← eqBound]; exact hChildren.1
                                          have hArgLt : argExpr.val < bound := by rw [← eqBound]; exact hChildren.2
                                          apply succeedsWith_bind
                                            (inductiveHyp calleeExpr.val hCalleeLt curLocals curLoopCtx calleeExpr calleeEntry.ty rfl)
                                          intro calleeOk hCalleeSpec
                                          cases calleeOk with
                                          | false =>
                                              simp only [Bool.false_eq_true, ↓reduceIte]
                                              apply succeedsWith_of_ok
                                              intro hFalse; cases hFalse
                                          | true =>
                                              simp only [↓reduceIte]
                                              apply succeedsWith_mono
                                                (inductiveHyp argExpr.val hArgLt curLocals curLoopCtx argExpr paramTy rfl)
                                              intro argOk hArgSpec hTrue
                                              exact CoreExprWellTyped.callValue calleeExpr argExpr calleeEntry fnParams paramTy tyNode
                                                hLookupExpr hLookupTyExp hConc hGetCallee hGetCalleeTy
                                                hParamsSingleton (hCalleeSpec rfl) (hArgSpec hTrue)
                                    · have hCondFalse : ((decide (Slice.len fnParams = 1#usize)) && (decide (fnRet = curExpectedTy))) = false := by
                                        cases h1 : decide (Slice.len fnParams = 1#usize) <;>
                                        cases h2 : decide (fnRet = curExpectedTy) <;>
                                        simp_all
                                      simp only [hCondFalse, Bool.false_eq_true, ↓reduceIte]
                                      apply succeedsWith_of_ok
                                      intro hFalse; cases hFalse
                                | Unit | Prim _ | Array _ | Tuple _ | Nominal _ | Ctx _ | Param _ =>
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                    | CallFunc funcIdx args =>
                        have hEntryEq : entry = { node := CoreExprNode.CallFunc funcIdx args, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        apply succeedsWith_bind (slice_get_usize_spec funcs funcIdx)
                        intro maybeSig hGetSig
                        cases maybeSig with
                        | none =>
                            apply succeedsWith_of_ok
                            intro hFalse; cases hFalse
                        | some sig =>
                            simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
                            by_cases hCond : sig.ret = curExpectedTy ∧ Slice.len sig.params = Slice.len args
                            · rcases hCond with ⟨hRetEq, hLenEq⟩
                              have hListLenEq : sig.params.val.length = args.val.length := by
                                have hVal := congrArg UScalar.val hLenEq
                                simpa [Slice.len] using hVal
                              simp only [hRetEq, hLenEq, decide_true, Bool.and_self, ↓reduceIte, vec_deref_eq, bind_ok]
                              apply succeedsWith_mono
                                (check_expr_list_step_sound typePool exprPool funcs curLocals curLoopCtx
                                  (vecAsSlice args) (vecAsSlice sig.params) 0#usize concreteOnly
                                  (fun argExpr hMem paramTy =>
                                    inductiveHyp argExpr.val (by rw [← eqBound]; exact hChildren argExpr hMem)
                                      curLocals curLoopCtx argExpr paramTy rfl))
                              intro listOk hListSpec hTrue
                              refine CoreExprWellTyped.callFunc funcIdx args sig tyNode
                                hLookupExpr hLookupTyExp hConc hGetSig hRetEq hListLenEq ?_
                              intro pos argExpr paramTy hAtArg hAtParam
                              obtain ⟨tyFound, hAtFound, hWT⟩ := hListSpec hTrue pos argExpr (Nat.zero_le _) hAtArg
                              rw [vecAsSlice_val, hAtParam] at hAtFound
                              cases hAtFound
                              exact hWT
                            · have hCondFalse : ((decide (sig.ret = curExpectedTy)) && (decide (Slice.len sig.params = Slice.len args))) = false := by
                                cases h1 : decide (sig.ret = curExpectedTy) <;>
                                cases h2 : decide (Slice.len sig.params = Slice.len args) <;>
                                simp_all
                              simp only [hCondFalse, Bool.false_eq_true, ↓reduceIte]
                              apply succeedsWith_of_ok
                              intro hFalse; cases hFalse
                    | Loop entries =>
                        have hEntryEq : entry = { node := CoreExprNode.Loop entries, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        simp only [alloc.vec.Vec.is_empty, alloc.vec.Vec.len,
                          rust_primitives.sequence.seq_len, core.slice.Slice.len,
                          rust_primitives.slice.slice_length, bind_ok]
                        by_cases hEmpty : Slice.len entries = 0#usize
                        · simp only [hEmpty, decide_true, ↓reduceIte]
                          apply succeedsWith_of_ok
                          intro hFalse; cases hFalse
                        · have hNonEmpty : entries.val ≠ [] := by
                            intro hNil
                            apply hEmpty
                            apply UScalar.eq_of_val_eq
                            simp [Slice.len, hNil]
                          simp only [hEmpty, decide_false, Bool.false_eq_true, ↓reduceIte,
                            vec_deref_eq, bind_ok]
                          let nextCtx : LoopContext :=
                            { entry_count := Slice.len entries, param_count := Slice.len curLocals }
                          apply succeedsWith_mono
                            (check_same_ty_list_step_sound typePool exprPool funcs curLocals
                              (core.option.Option.Some nextCtx) (vecAsSlice entries) curExpectedTy 0#usize concreteOnly
                              (fun entryExpr hMem =>
                                inductiveHyp entryExpr.val (by rw [← eqBound]; exact hChildren entryExpr hMem)
                                  curLocals (core.option.Option.Some nextCtx) entryExpr curExpectedTy rfl))
                          intro listOk hListSpec hTrue
                          refine CoreExprWellTyped.loopExpr entries nextCtx tyNode
                            hLookupExpr hLookupTyExp hConc hNonEmpty (by simp [nextCtx, Slice.len])
                            (by simp [nextCtx, Slice.len]) ?_
                          intro pos entryExpr hAtEntry
                          exact hListSpec hTrue pos entryExpr (Nat.zero_le _) hAtEntry
                    | Continue targetFunc targetEntry args =>
                        have hEntryEq : entry = { node := CoreExprNode.Continue targetFunc targetEntry args, ty := curExpectedTy } := by
                          cases entry; simp only [CoreExprEntry.mk.injEq]; exact ⟨hNode, hTyEq⟩
                        rw [hEntryEq] at hLookupExpr
                        rw [hNode] at hChildren
                        cases targetFunc with
                        | none =>
                            cases curLoopCtx with
                            | none =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                            | some ctx =>
                                apply succeedsWith_bind (slice_get_range_zero_spec curLocals ctx.param_count)
                                intro maybeParamSlice hRangeSpec
                                cases maybeParamSlice with
                                | none =>
                                    apply succeedsWith_of_ok
                                    intro hFalse; cases hFalse
                                | some paramSlice =>
                                    rcases hRangeSpec with ⟨hParamLe, hParamTake⟩
                                    simp only [core.slice.Slice.len, rust_primitives.slice.slice_length,
                                      alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
                                    by_cases hCond : targetEntry < ctx.entry_count ∧ Slice.len paramSlice = Slice.len args
                                    · rcases hCond with ⟨hEntryLt, hLenEq⟩
                                      have hEntryLtVal : targetEntry.val < ctx.entry_count.val := hEntryLt
                                      have hListLenEq : (curLocals.val.take ctx.param_count.val).length = args.val.length := by
                                        have hVal := congrArg UScalar.val hLenEq
                                        rw [← hParamTake]
                                        simpa [Slice.len] using hVal
                                      simp only [hEntryLt, hLenEq, decide_true, Bool.and_self, ↓reduceIte,
                                        vec_deref_eq, bind_ok]
                                      apply succeedsWith_mono
                                        (check_expr_list_step_sound typePool exprPool funcs curLocals
                                          (core.option.Option.Some ctx) (vecAsSlice args) paramSlice 0#usize concreteOnly
                                          (fun argExpr hMem paramTy =>
                                            inductiveHyp argExpr.val (by rw [← eqBound]; exact hChildren argExpr hMem)
                                              curLocals (core.option.Option.Some ctx) argExpr paramTy rfl))
                                      intro listOk hListSpec hTrue
                                      refine CoreExprWellTyped.continueLocal ctx targetEntry args tyNode
                                        hLookupExpr hLookupTyExp hConc hParamLe hEntryLtVal hListLenEq ?_
                                      intro pos argExpr paramTy hAtArg hAtParam
                                      obtain ⟨tyFound, hAtFound, hWT⟩ := hListSpec hTrue pos argExpr (Nat.zero_le _) hAtArg
                                      rw [hParamTake, hAtParam] at hAtFound
                                      cases hAtFound
                                      exact hWT
                                    · have hCondFalse : ((decide (targetEntry < ctx.entry_count)) && (decide (Slice.len paramSlice = Slice.len args))) = false := by
                                        cases h1 : decide (targetEntry < ctx.entry_count) <;>
                                        cases h2 : decide (Slice.len paramSlice = Slice.len args) <;>
                                        simp_all
                                      simp only [hCondFalse, Bool.false_eq_true, ↓reduceIte]
                                      apply succeedsWith_of_ok
                                      intro hFalse; cases hFalse
                        | some funcIdx =>
                            apply succeedsWith_bind (slice_get_usize_spec funcs funcIdx)
                            intro maybeSig hGetSig
                            cases maybeSig with
                            | none =>
                                apply succeedsWith_of_ok
                                intro hFalse; cases hFalse
                            | some sig =>
                                simp only [alloc.vec.Vec.len, rust_primitives.sequence.seq_len, bind_ok]
                                by_cases hCond : sig.ret = curExpectedTy ∧ targetEntry < sig.loop_entries ∧ Slice.len sig.params = Slice.len args
                                · rcases hCond with ⟨hRetEq, hEntryLt, hLenEq⟩
                                  have hEntryLtVal : targetEntry.val < sig.loop_entries.val := hEntryLt
                                  have hListLenEq : sig.params.val.length = args.val.length := by
                                    have hVal := congrArg UScalar.val hLenEq
                                    simpa [Slice.len] using hVal
                                  simp only [hRetEq, hEntryLt, hLenEq, decide_true, Bool.and_self, ↓reduceIte,
                                    vec_deref_eq, bind_ok]
                                  apply succeedsWith_mono
                                    (check_expr_list_step_sound typePool exprPool funcs curLocals curLoopCtx
                                      (vecAsSlice args) (vecAsSlice sig.params) 0#usize concreteOnly
                                      (fun argExpr hMem paramTy =>
                                        inductiveHyp argExpr.val (by rw [← eqBound]; exact hChildren argExpr hMem)
                                          curLocals curLoopCtx argExpr paramTy rfl))
                                  intro listOk hListSpec hTrue
                                  refine CoreExprWellTyped.continueFunc funcIdx targetEntry args sig tyNode
                                    hLookupExpr hLookupTyExp hConc hGetSig hRetEq hEntryLtVal hListLenEq ?_
                                  intro pos argExpr paramTy hAtArg hAtParam
                                  obtain ⟨tyFound, hAtFound, hWT⟩ := hListSpec hTrue pos argExpr (Nat.zero_le _) hAtArg
                                  rw [vecAsSlice_val, hAtParam] at hAtFound
                                  cases hAtFound
                                  exact hWT
                                · have hCondFalse : (((decide (sig.ret = curExpectedTy)) && (decide (targetEntry < sig.loop_entries))) && (decide (Slice.len sig.params = Slice.len args))) = false := by
                                    cases h1 : decide (sig.ret = curExpectedTy) <;>
                                    cases h2 : decide (targetEntry < sig.loop_entries) <;>
                                    cases h3 : decide (Slice.len sig.params = Slice.len args) <;>
                                    simp_all
                                  simp only [hCondFalse, Bool.false_eq_true, ↓reduceIte]
                                  apply succeedsWith_of_ok
                                  intro hFalse; cases hFalse
          · simp only [hTyEq, decide_false, Bool.false_eq_true, ↓reduceIte]
            apply succeedsWith_of_ok
            intro hFalse; cases hFalse

/-- Soundness of Hax-extracted `check_expr_list`: whenever it returns `ok true`,
    every expression at index `≥ startIndex` has a matching expected type and
    satisfies `CoreExprWellTyped`. -/
theorem check_expr_list_sound
    (typePool : CoreTyPool)
    (tyPoolWF : WellFormedTyPool typePool)
    (exprPool : CoreExprPool)
    (exprPoolWF : WellFormedExprPool exprPool)
    (funcs : Slice CoreFuncSig)
    (locals : Slice CoreTyId)
    (loopCtx : core.option.Option LoopContext)
    (exprs : Slice CoreExprId)
    (expectedTys : Slice CoreTyId)
    (startIndex : Std.Usize)
    (concreteOnly : Bool) :
    SucceedsWith
      (check_expr_list typePool exprPool funcs locals loopCtx exprs expectedTys startIndex concreteOnly)
      fun accepted =>
        accepted = true →
        CheckExprListSpec typePool exprPool funcs.val locals.val loopCtx
          exprs.val expectedTys.val startIndex.val concreteOnly :=
  check_expr_list_step_sound typePool exprPool funcs locals loopCtx exprs expectedTys startIndex concreteOnly
    (fun exprId _ expectedTy =>
      check_core_expr_sound typePool tyPoolWF exprPool exprPoolWF funcs locals loopCtx exprId expectedTy concreteOnly)

/-- Soundness of Hax-extracted `check_same_ty_list`: whenever it returns `ok true`,
    every expression at index `≥ startIndex` satisfies `CoreExprWellTyped` at `expectedTy`. -/
theorem check_same_ty_list_sound
    (typePool : CoreTyPool)
    (tyPoolWF : WellFormedTyPool typePool)
    (exprPool : CoreExprPool)
    (exprPoolWF : WellFormedExprPool exprPool)
    (funcs : Slice CoreFuncSig)
    (locals : Slice CoreTyId)
    (loopCtx : core.option.Option LoopContext)
    (exprs : Slice CoreExprId)
    (expectedTy : CoreTyId)
    (startIndex : Std.Usize)
    (concreteOnly : Bool) :
    SucceedsWith
      (check_same_ty_list typePool exprPool funcs locals loopCtx exprs expectedTy startIndex concreteOnly)
      fun accepted =>
        accepted = true →
        CheckSameTyListSpec typePool exprPool funcs.val locals.val loopCtx
          exprs.val expectedTy startIndex.val concreteOnly :=
  check_same_ty_list_step_sound typePool exprPool funcs locals loopCtx exprs expectedTy startIndex concreteOnly
    (fun exprId _ =>
      check_core_expr_sound typePool tyPoolWF exprPool exprPoolWF funcs locals loopCtx exprId expectedTy concreteOnly)

/-! ## Section 4: First-Principles Core Type Safety (`core_progress`, `core_preservation`, `checked_never_stuck`) -/

/-- Free variables of a shifted term: indices in `[cutoff, cutoff + delta)` are never free,
    and every free variable comes from the corresponding unshifted variable. -/
private theorem freeIn_shift_inv
    (delta cutoff targetIndex : Nat)
    (term : CoreTerm)
    (hFree : coreTermFreeIn targetIndex (shiftCoreTerm delta cutoff term)) :
    (targetIndex < cutoff ∧ coreTermFreeIn targetIndex term) ∨
    (cutoff + delta ≤ targetIndex ∧ coreTermFreeIn (targetIndex - delta) term) := by
  induction term generalizing cutoff targetIndex with
  | unitVal | boolVal _ | intVal _ _ =>
      cases hFree
  | var index =>
      dsimp only [shiftCoreTerm] at hFree
      by_cases hLt : index < cutoff
      · simp only [hLt, ↓reduceIte, coreTermFreeIn] at hFree
        subst hFree
        exact Or.inl ⟨hLt, rfl⟩
      · simp only [hLt, ↓reduceIte, coreTermFreeIn] at hFree
        subst hFree
        exact Or.inr ⟨by omega, by simp [coreTermFreeIn]⟩
  | pair leftTerm rightTerm leftIH rightIH =>
      cases hFree with
      | inl hLeft =>
          rcases leftIH cutoff targetIndex hLeft with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inl hF⟩
          · exact Or.inr ⟨hGe, Or.inl hF⟩
      | inr hRight =>
          rcases rightIH cutoff targetIndex hRight with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inr hF⟩
          · exact Or.inr ⟨hGe, Or.inr hF⟩
  | fst baseTerm baseIH =>
      exact baseIH cutoff targetIndex hFree
  | snd baseTerm baseIH =>
      exact baseIH cutoff targetIndex hFree
  | ifExpr condTerm thenTerm elseTerm condIH thenIH elseIH =>
      rcases hFree with hCond | hThen | hElse
      · rcases condIH cutoff targetIndex hCond with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
        · exact Or.inl ⟨hLt, Or.inl hF⟩
        · exact Or.inr ⟨hGe, Or.inl hF⟩
      · rcases thenIH cutoff targetIndex hThen with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
        · exact Or.inl ⟨hLt, Or.inr (Or.inl hF)⟩
        · exact Or.inr ⟨hGe, Or.inr (Or.inl hF)⟩
      · rcases elseIH cutoff targetIndex hElse with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
        · exact Or.inl ⟨hLt, Or.inr (Or.inr hF)⟩
        · exact Or.inr ⟨hGe, Or.inr (Or.inr hF)⟩
  | letExpr valueTerm bodyTerm valIH bodyIH =>
      cases hFree with
      | inl hVal =>
          rcases valIH cutoff targetIndex hVal with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inl hF⟩
          · exact Or.inr ⟨hGe, Or.inl hF⟩
      | inr hBody =>
          rcases bodyIH (cutoff + 1) (targetIndex + 1) hBody with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨by omega, Or.inr hF⟩
          · exact Or.inr ⟨by omega, Or.inr (by simpa [show targetIndex + 1 - delta = targetIndex - delta + 1 by omega] using hF)⟩
  | intEq _ leftTerm rightTerm leftIH rightIH =>
      cases hFree with
      | inl hLeft =>
          rcases leftIH cutoff targetIndex hLeft with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inl hF⟩
          · exact Or.inr ⟨hGe, Or.inl hF⟩
      | inr hRight =>
          rcases rightIH cutoff targetIndex hRight with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inr hF⟩
          · exact Or.inr ⟨hGe, Or.inr hF⟩
  | boolNot argTerm argIH =>
      exact argIH cutoff targetIndex hFree
  | lambda _ bodyTerm bodyIH =>
      rcases bodyIH (cutoff + 1) (targetIndex + 1) hFree with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
      · exact Or.inl ⟨by omega, hF⟩
      · exact Or.inr ⟨by omega, by
          dsimp only [coreTermFreeIn]
          simpa [show targetIndex + 1 - delta = targetIndex - delta + 1 by omega] using hF⟩
  | app calleeTerm argTerm calleeIH argIH =>
      cases hFree with
      | inl hCallee =>
          rcases calleeIH cutoff targetIndex hCallee with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inl hF⟩
          · exact Or.inr ⟨hGe, Or.inl hF⟩
      | inr hArg =>
          rcases argIH cutoff targetIndex hArg with ⟨hLt, hF⟩ | ⟨hGe, hF⟩
          · exact Or.inl ⟨hLt, Or.inr hF⟩
          · exact Or.inr ⟨hGe, Or.inr hF⟩

/-- A term well-typed in `typeEnv` has no free variables at or above `typeEnv.length`. -/
private theorem core_freeIn_lt_env_length
    {typeEnv : List CoreType}
    {term : CoreTerm}
    {termType : CoreType}
    (typed : CoreTermHasType typeEnv term termType) :
    ∀ (varIndex : Nat), coreTermFreeIn varIndex term → varIndex < typeEnv.length := by
  induction typed with
  | unitVal _ | boolVal _ _ | intVal _ _ _ _ =>
      intro _ hFree; cases hFree
  | var _ varIndex _ hLookup =>
      intro queryIndex hFree
      dsimp only [coreTermFreeIn] at hFree
      subst hFree
      exact list_index_lt_of_getElem?_some hLookup
  | pair _ _ leftIH rightIH =>
      intro queryIndex hFree
      cases hFree with
      | inl hL => exact leftIH queryIndex hL
      | inr hR => exact rightIH queryIndex hR
  | fst _ baseIH | snd _ baseIH | boolNot _ baseIH =>
      exact baseIH
  | ifExpr _ _ _ condIH thenIH elseIH =>
      intro queryIndex hFree
      rcases hFree with hC | hT | hE
      · exact condIH queryIndex hC
      · exact thenIH queryIndex hT
      · exact elseIH queryIndex hE
  | letExpr _ _ valIH bodyIH =>
      intro queryIndex hFree
      cases hFree with
      | inl hV => exact valIH queryIndex hV
      | inr hB =>
          have hLt := bodyIH (queryIndex + 1) hB
          simp only [List.length_cons] at hLt
          omega
  | intEq _ _ leftIH rightIH =>
      intro queryIndex hFree
      cases hFree with
      | inl hL => exact leftIH queryIndex hL
      | inr hR => exact rightIH queryIndex hR
  | lambda _ _ bodyIH =>
      intro queryIndex hFree
      have hLt := bodyIH (queryIndex + 1) hFree
      simp only [List.length_cons] at hLt
      omega
  | app _ _ calleeIH argIH =>
      intro queryIndex hFree
      cases hFree with
      | inl hC => exact calleeIH queryIndex hC
      | inr hA => exact argIH queryIndex hA

/-- Free variables of `substCoreTerm targetIndex replacement term` when `replacement` is closed. -/
private theorem freeIn_subst_closed
    (targetIndex queryIndex : Nat)
    (replacement term : CoreTerm)
    (closedReplacement : ∀ (varIndex : Nat), ¬ coreTermFreeIn varIndex replacement)
    (hFree : coreTermFreeIn queryIndex (substCoreTerm targetIndex replacement term)) :
    (queryIndex < targetIndex ∧ coreTermFreeIn queryIndex term) ∨
    (targetIndex ≤ queryIndex ∧ coreTermFreeIn (queryIndex + 1) term) := by
  induction term generalizing targetIndex queryIndex replacement with
  | unitVal | boolVal _ | intVal _ _ =>
      cases hFree
  | var index =>
      dsimp only [substCoreTerm] at hFree
      by_cases hEq : index = targetIndex
      · simp only [hEq, beq_self_eq_true, ↓reduceIte] at hFree
        exact False.elim (closedReplacement queryIndex hFree)
      · have hBeqFalse : (index == targetIndex) = false := beq_false_of_ne hEq
        simp only [hBeqFalse, Bool.false_eq_true, ↓reduceIte] at hFree
        by_cases hGt : targetIndex < index
        · simp only [hGt, ↓reduceIte, coreTermFreeIn] at hFree
          exact Or.inr ⟨by omega, by simp [coreTermFreeIn]; omega⟩
        · simp only [hGt, ↓reduceIte, coreTermFreeIn] at hFree
          exact Or.inl ⟨by omega, hFree⟩
  | pair leftTerm rightTerm leftIH rightIH =>
      cases hFree with
      | inl hL =>
          rcases leftIH targetIndex queryIndex replacement closedReplacement hL with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inl h2⟩
          · exact Or.inr ⟨h1, Or.inl h2⟩
      | inr hR =>
          rcases rightIH targetIndex queryIndex replacement closedReplacement hR with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inr h2⟩
          · exact Or.inr ⟨h1, Or.inr h2⟩
  | fst baseTerm baseIH | snd baseTerm baseIH | boolNot baseTerm baseIH =>
      exact baseIH targetIndex queryIndex replacement closedReplacement hFree
  | ifExpr condTerm thenTerm elseTerm condIH thenIH elseIH =>
      rcases hFree with hC | hT | hE
      · rcases condIH targetIndex queryIndex replacement closedReplacement hC with ⟨h1, h2⟩ | ⟨h1, h2⟩
        · exact Or.inl ⟨h1, Or.inl h2⟩
        · exact Or.inr ⟨h1, Or.inl h2⟩
      · rcases thenIH targetIndex queryIndex replacement closedReplacement hT with ⟨h1, h2⟩ | ⟨h1, h2⟩
        · exact Or.inl ⟨h1, Or.inr (Or.inl h2)⟩
        · exact Or.inr ⟨h1, Or.inr (Or.inl h2)⟩
      · rcases elseIH targetIndex queryIndex replacement closedReplacement hE with ⟨h1, h2⟩ | ⟨h1, h2⟩
        · exact Or.inl ⟨h1, Or.inr (Or.inr h2)⟩
        · exact Or.inr ⟨h1, Or.inr (Or.inr h2)⟩
  | letExpr valueTerm bodyTerm valIH bodyIH =>
      cases hFree with
      | inl hV =>
          rcases valIH targetIndex queryIndex replacement closedReplacement hV with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inl h2⟩
          · exact Or.inr ⟨h1, Or.inl h2⟩
      | inr hB =>
          have hClosedShift : ∀ (varIndex : Nat), ¬ coreTermFreeIn varIndex (shiftCoreTerm 1 0 replacement) := by
            intro varIndex hF
            rcases freeIn_shift_inv 1 0 varIndex replacement hF with ⟨hLt, _⟩ | ⟨_, hOrig⟩
            · omega
            · exact closedReplacement _ hOrig
          rcases bodyIH (targetIndex + 1) (queryIndex + 1) (shiftCoreTerm 1 0 replacement) hClosedShift hB with
            ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨by omega, Or.inr h2⟩
          · exact Or.inr ⟨by omega, Or.inr h2⟩
  | intEq _ leftTerm rightTerm leftIH rightIH =>
      cases hFree with
      | inl hL =>
          rcases leftIH targetIndex queryIndex replacement closedReplacement hL with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inl h2⟩
          · exact Or.inr ⟨h1, Or.inl h2⟩
      | inr hR =>
          rcases rightIH targetIndex queryIndex replacement closedReplacement hR with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inr h2⟩
          · exact Or.inr ⟨h1, Or.inr h2⟩
  | lambda _ bodyTerm bodyIH =>
      have hClosedShift : ∀ (varIndex : Nat), ¬ coreTermFreeIn varIndex (shiftCoreTerm 1 0 replacement) := by
        intro varIndex hF
        rcases freeIn_shift_inv 1 0 varIndex replacement hF with ⟨hLt, _⟩ | ⟨_, hOrig⟩
        · omega
        · exact closedReplacement _ hOrig
      rcases bodyIH (targetIndex + 1) (queryIndex + 1) (shiftCoreTerm 1 0 replacement) hClosedShift hFree with
        ⟨h1, h2⟩ | ⟨h1, h2⟩
      · exact Or.inl ⟨by omega, h2⟩
      · exact Or.inr ⟨by omega, h2⟩
  | app calleeTerm argTerm calleeIH argIH =>
      cases hFree with
      | inl hC =>
          rcases calleeIH targetIndex queryIndex replacement closedReplacement hC with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inl h2⟩
          · exact Or.inr ⟨h1, Or.inl h2⟩
      | inr hA =>
          rcases argIH targetIndex queryIndex replacement closedReplacement hA with ⟨h1, h2⟩ | ⟨h1, h2⟩
          · exact Or.inl ⟨h1, Or.inr h2⟩
          · exact Or.inr ⟨h1, Or.inr h2⟩

/-- Environment weakening holds unconditionally for any `extraEnv` (even when `extraEnv`
    contains effect-carrying `CoreType.ctx` bindings), because shifting avoids capturing
    the newly inserted slots. -/
theorem core_weaken
    {prefixEnv extraEnv suffixEnv : List CoreType}
    {term : CoreTerm}
    {termType : CoreType}
    (typed : CoreTermHasType (prefixEnv ++ suffixEnv) term termType) :
    CoreTermHasType (prefixEnv ++ extraEnv ++ suffixEnv)
      (shiftCoreTerm extraEnv.length prefixEnv.length term) termType := by
  generalize eqEnv : prefixEnv ++ suffixEnv = fullEnv at typed
  induction typed generalizing prefixEnv with
  | unitVal _ => exact CoreTermHasType.unitVal _
  | boolVal _ flag => exact CoreTermHasType.boolVal _ flag
  | intVal _ intKind mathValue inRange => exact CoreTermHasType.intVal _ intKind mathValue inRange
  | var _ varIndex varType hLookup =>
      subst eqEnv
      dsimp only [shiftCoreTerm]
      by_cases hInPrefix : varIndex < prefixEnv.length
      · simp only [hInPrefix, ↓reduceIte]
        apply CoreTermHasType.var
        rw [List.getElem?_append_left hInPrefix] at hLookup
        rw [List.append_assoc, List.getElem?_append_left hInPrefix]
        exact hLookup
      · simp only [hInPrefix, ↓reduceIte]
        apply CoreTermHasType.var
        rw [List.getElem?_append_right (Nat.le_of_not_lt hInPrefix)] at hLookup
        rw [List.getElem?_append_right (by simp; omega)]
        simpa [List.length_append, show varIndex + extraEnv.length - (prefixEnv.length + extraEnv.length) =
          varIndex - prefixEnv.length by omega] using hLookup
  | pair _ _ leftIH rightIH =>
      exact CoreTermHasType.pair (leftIH eqEnv) (rightIH eqEnv)
  | fst _ baseIH =>
      exact CoreTermHasType.fst (baseIH eqEnv)
  | snd _ baseIH =>
      exact CoreTermHasType.snd (baseIH eqEnv)
  | ifExpr _ _ _ condIH thenIH elseIH =>
      exact CoreTermHasType.ifExpr (condIH eqEnv) (thenIH eqEnv) (elseIH eqEnv)
  | @letExpr _ _ _ boundType _ _ _ valIH bodyIH =>
      exact CoreTermHasType.letExpr (valIH eqEnv)
        (bodyIH (prefixEnv := boundType :: prefixEnv) (by simp [eqEnv]))
  | intEq _ _ leftIH rightIH =>
      exact CoreTermHasType.intEq (leftIH eqEnv) (rightIH eqEnv)
  | boolNot _ argIH =>
      exact CoreTermHasType.boolNot (argIH eqEnv)
  | lambda hCaptures _ bodyIH =>
      rename_i paramType _ bodyTerm _
      subst eqEnv
      refine CoreTermHasType.lambda ?_ (bodyIH (prefixEnv := paramType :: prefixEnv) rfl)
      intro outerIndex outerType hFreeShift hGetOuter
      rcases freeIn_shift_inv extraEnv.length (prefixEnv.length + 1) (outerIndex + 1) bodyTerm hFreeShift with
        ⟨hLt, hFreeOrig⟩ | ⟨hGe, hFreeOrig⟩
      · have hOuterLt : outerIndex < prefixEnv.length := by omega
        rw [List.append_assoc, List.getElem?_append_left hOuterLt] at hGetOuter
        exact hCaptures outerIndex outerType hFreeOrig
          (by rw [List.getElem?_append_left hOuterLt]; exact hGetOuter)
      · have hGeSum : prefixEnv.length + extraEnv.length ≤ outerIndex := by omega
        rw [List.getElem?_append_right (by simp; omega)] at hGetOuter
        have hSubEq : outerIndex + 1 - extraEnv.length = (outerIndex - extraEnv.length) + 1 := by omega
        rw [hSubEq] at hFreeOrig
        have hLookupOrig : (prefixEnv ++ suffixEnv)[outerIndex - extraEnv.length]? = some outerType := by
          rw [List.getElem?_append_right (by omega)]
          simpa [List.length_append, show outerIndex - extraEnv.length - prefixEnv.length =
            outerIndex - (prefixEnv.length + extraEnv.length) by omega] using hGetOuter
        exact hCaptures (outerIndex - extraEnv.length) outerType hFreeOrig hLookupOrig
  | app _ _ calleeIH argIH =>
      exact CoreTermHasType.app (calleeIH eqEnv) (argIH eqEnv)

/-- Shifting above all free variables of a term leaves it unchanged. -/
private theorem shift_above_free_eq (delta cutoff : Nat) (term : CoreTerm)
    (noFreeAbove : ∀ (varIndex : Nat), cutoff ≤ varIndex → ¬ coreTermFreeIn varIndex term) :
    shiftCoreTerm delta cutoff term = term := by
  induction term generalizing cutoff with
  | unitVal | boolVal _ | intVal _ _ => rfl
  | var index =>
      dsimp only [shiftCoreTerm]
      by_cases hLt : index < cutoff
      · simp [hLt]
      · exact False.elim (noFreeAbove index (Nat.le_of_not_lt hLt) rfl)
  | pair leftTerm rightTerm leftIH rightIH =>
      dsimp only [shiftCoreTerm]
      rw [leftIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inl hF)),
          rightIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inr hF))]
  | fst baseTerm baseIH | snd baseTerm baseIH | boolNot baseTerm baseIH =>
      dsimp only [shiftCoreTerm]
      rw [baseIH cutoff noFreeAbove]
  | ifExpr condTerm thenTerm elseTerm condIH thenIH elseIH =>
      dsimp only [shiftCoreTerm]
      rw [condIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inl hF)),
          thenIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inr (Or.inl hF))),
          elseIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inr (Or.inr hF)))]
  | letExpr valueTerm bodyTerm valIH bodyIH =>
      dsimp only [shiftCoreTerm]
      rw [valIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inl hF))]
      rw [bodyIH (cutoff + 1) (fun v hGe hF => by
        cases v with
        | zero => omega
        | succ prev => exact noFreeAbove prev (by omega) (Or.inr hF))]
  | intEq _ leftTerm rightTerm leftIH rightIH =>
      dsimp only [shiftCoreTerm]
      rw [leftIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inl hF)),
          rightIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inr hF))]
  | lambda _ bodyTerm bodyIH =>
      dsimp only [shiftCoreTerm]
      rw [bodyIH (cutoff + 1) (fun v hGe hF => by
        cases v with
        | zero => omega
        | succ prev => exact noFreeAbove prev (by omega) hF)]
  | app calleeTerm argTerm calleeIH argIH =>
      dsimp only [shiftCoreTerm]
      rw [calleeIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inl hF)),
          argIH cutoff (fun v hGe hF => noFreeAbove v hGe (Or.inr hF))]

/-- Shifting a closed term does nothing. -/
private theorem shift_closed_eq (delta cutoff : Nat) (term : CoreTerm)
    (closedTerm : ∀ (varIndex : Nat), ¬ coreTermFreeIn varIndex term) :
    shiftCoreTerm delta cutoff term = term :=
  shift_above_free_eq delta cutoff term (fun v _ => closedTerm v)

/-- Closed substitution preserves typing (and effect-capture isolation). -/
theorem core_subst_closed_preserves_type
    {prefixEnv : List CoreType}
    {boundType termType : CoreType}
    {term replacement : CoreTerm}
    (typedTerm : CoreTermHasType (prefixEnv ++ [boundType]) term termType)
    (typedReplacement : CoreTermHasType [] replacement boundType) :
    CoreTermHasType prefixEnv
      (substCoreTerm prefixEnv.length replacement term) termType := by
  have closedReplacement : ∀ (varIndex : Nat), ¬ coreTermFreeIn varIndex replacement := by
    intro varIndex hFree
    have hLt := core_freeIn_lt_env_length typedReplacement varIndex hFree
    simp at hLt
  generalize eqEnv : prefixEnv ++ [boundType] = fullEnv at typedTerm
  induction typedTerm generalizing prefixEnv replacement with
  | unitVal _ => exact CoreTermHasType.unitVal _
  | boolVal _ flag => exact CoreTermHasType.boolVal _ flag
  | intVal _ intKind mathValue inRange => exact CoreTermHasType.intVal _ intKind mathValue inRange
  | var _ varIndex varType hLookup =>
      subst eqEnv
      dsimp only [substCoreTerm]
      by_cases hEq : varIndex = prefixEnv.length
      · subst hEq
        simp only [beq_self_eq_true, ↓reduceIte]
        rw [List.getElem?_append_right (Nat.le_refl _), Nat.sub_self,
          List.getElem?_cons_zero, Option.some.injEq] at hLookup
        subst hLookup
        have hWeak := core_weaken (prefixEnv := []) (extraEnv := prefixEnv) (suffixEnv := [])
          typedReplacement
        simp only [List.nil_append, List.append_nil, List.length_nil] at hWeak
        rwa [shift_closed_eq prefixEnv.length 0 replacement closedReplacement] at hWeak
      · have hBeqFalse : (varIndex == prefixEnv.length) = false := beq_false_of_ne hEq
        simp only [hBeqFalse, Bool.false_eq_true, ↓reduceIte]
        have hLtLen := list_index_lt_of_getElem?_some hLookup
        simp only [List.length_append, List.length_singleton] at hLtLen
        have hLtPrefix : varIndex < prefixEnv.length := by omega
        have hNotGt : ¬ (prefixEnv.length < varIndex) := by omega
        simp only [hNotGt, ↓reduceIte]
        apply CoreTermHasType.var
        rw [List.getElem?_append_left hLtPrefix] at hLookup
        exact hLookup
  | pair _ _ leftIH rightIH =>
      exact CoreTermHasType.pair
        (leftIH typedReplacement closedReplacement eqEnv)
        (rightIH typedReplacement closedReplacement eqEnv)
  | fst _ baseIH =>
      exact CoreTermHasType.fst (baseIH typedReplacement closedReplacement eqEnv)
  | snd _ baseIH =>
      exact CoreTermHasType.snd (baseIH typedReplacement closedReplacement eqEnv)
  | ifExpr _ _ _ condIH thenIH elseIH =>
      exact CoreTermHasType.ifExpr
        (condIH typedReplacement closedReplacement eqEnv)
        (thenIH typedReplacement closedReplacement eqEnv)
        (elseIH typedReplacement closedReplacement eqEnv)
  | @letExpr _ _ _ letBoundType _ _ _ valIH bodyIH =>
      exact CoreTermHasType.letExpr
        (valIH typedReplacement closedReplacement eqEnv)
        (by
          rw [shift_closed_eq 1 0 replacement closedReplacement]
          exact bodyIH (prefixEnv := letBoundType :: prefixEnv) typedReplacement closedReplacement
            (by simp [eqEnv]))
  | intEq _ _ leftIH rightIH =>
      exact CoreTermHasType.intEq
        (leftIH typedReplacement closedReplacement eqEnv)
        (rightIH typedReplacement closedReplacement eqEnv)
  | boolNot _ argIH =>
      exact CoreTermHasType.boolNot (argIH typedReplacement closedReplacement eqEnv)
  | lambda hCaptures _ bodyIH =>
      rename_i paramType _ bodyTerm _
      subst eqEnv
      refine CoreTermHasType.lambda ?_ ?_
      · intro outerIndex outerType hFreeSubst hGetOuter
        rw [shift_closed_eq 1 0 replacement closedReplacement] at hFreeSubst
        rcases freeIn_subst_closed (prefixEnv.length + 1) (outerIndex + 1) replacement bodyTerm
          closedReplacement hFreeSubst with ⟨hLt, hFreeOrig⟩ | ⟨hGe, _⟩
        · have hOuterLt : outerIndex < prefixEnv.length := by omega
          exact hCaptures outerIndex outerType hFreeOrig
            (by rw [List.getElem?_append_left hOuterLt]; exact hGetOuter)
        · have hOuterLt := list_index_lt_of_getElem?_some hGetOuter
          omega
      · rw [shift_closed_eq 1 0 replacement closedReplacement]
        exact bodyIH (prefixEnv := paramType :: prefixEnv) typedReplacement closedReplacement rfl
  | app _ _ calleeIH argIH =>
      exact CoreTermHasType.app
        (calleeIH typedReplacement closedReplacement eqEnv)
        (argIH typedReplacement closedReplacement eqEnv)

/-- **Progress Theorem** (first principles): every closed well-typed `CoreTerm` is
    either a value (`IsCoreValue`) or takes a small step (`CoreStep`). -/
theorem core_progress
    {term : CoreTerm}
    {termType : CoreType}
    (typed : CoreTermHasType [] term termType) :
    CoreNotStuck term := by
  generalize eqEnv : ([] : List CoreType) = env at typed
  induction typed with
  | unitVal _ =>
      exact Or.inl IsCoreValue.unitVal
  | boolVal _ flag =>
      exact Or.inl (IsCoreValue.boolVal flag)
  | intVal _ intKind mathValue inRange =>
      exact Or.inl (IsCoreValue.intVal intKind mathValue inRange)
  | var _ varIndex _ hLookup =>
      subst eqEnv; simp at hLookup
  | pair leftTyped rightTyped leftIH rightIH =>
      cases leftIH eqEnv with
      | inr hStepL =>
          obtain ⟨nextLeft, hStep⟩ := hStepL
          exact Or.inr ⟨_, CoreStep.pairLeft hStep⟩
      | inl hValL =>
          cases rightIH eqEnv with
          | inr hStepR =>
              obtain ⟨nextRight, hStep⟩ := hStepR
              exact Or.inr ⟨_, CoreStep.pairRight hValL hStep⟩
          | inl hValR =>
              exact Or.inl (IsCoreValue.pair hValL hValR)
  | fst baseTyped baseIH =>
      cases baseIH eqEnv with
      | inr hStepB =>
          obtain ⟨nextBase, hStep⟩ := hStepB
          exact Or.inr ⟨_, CoreStep.fstStep hStep⟩
      | inl hValB =>
          subst eqEnv
          cases hValB with
          | pair hValL hValR => exact Or.inr ⟨_, CoreStep.fstBeta hValL hValR⟩
          | unitVal | boolVal _ | intVal _ _ _ | lambda _ _ => cases baseTyped
  | snd baseTyped baseIH =>
      cases baseIH eqEnv with
      | inr hStepB =>
          obtain ⟨nextBase, hStep⟩ := hStepB
          exact Or.inr ⟨_, CoreStep.sndStep hStep⟩
      | inl hValB =>
          subst eqEnv
          cases hValB with
          | pair hValL hValR => exact Or.inr ⟨_, CoreStep.sndBeta hValL hValR⟩
          | unitVal | boolVal _ | intVal _ _ _ | lambda _ _ => cases baseTyped
  | ifExpr condTyped _ _ condIH _ _ =>
      cases condIH eqEnv with
      | inr hStepC =>
          obtain ⟨nextCond, hStep⟩ := hStepC
          exact Or.inr ⟨_, CoreStep.ifCond hStep⟩
      | inl hValC =>
          subst eqEnv
          cases hValC with
          | boolVal flag =>
              cases flag with
              | true => exact Or.inr ⟨_, CoreStep.ifTrue _ _⟩
              | false => exact Or.inr ⟨_, CoreStep.ifFalse _ _⟩
          | unitVal | intVal _ _ _ | pair _ _ | lambda _ _ => cases condTyped
  | letExpr _ _ valIH _ =>
      cases valIH eqEnv with
      | inr hStepV =>
          obtain ⟨nextVal, hStep⟩ := hStepV
          exact Or.inr ⟨_, CoreStep.letValue hStep⟩
      | inl hValV =>
          exact Or.inr ⟨_, CoreStep.letBeta hValV⟩
  | intEq leftTyped rightTyped leftIH rightIH =>
      cases leftIH eqEnv with
      | inr hStepL =>
          obtain ⟨nextLeft, hStep⟩ := hStepL
          exact Or.inr ⟨_, CoreStep.intEqLeft hStep⟩
      | inl hValL =>
          cases rightIH eqEnv with
          | inr hStepR =>
              obtain ⟨nextRight, hStep⟩ := hStepR
              exact Or.inr ⟨_, CoreStep.intEqRight hValL hStep⟩
          | inl hValR =>
              subst eqEnv
              cases hValL with
              | intVal leftKind leftInt _ =>
                  cases leftTyped
                  cases hValR with
                  | intVal rightKind rightInt _ =>
                      cases rightTyped
                      exact Or.inr ⟨_, CoreStep.intEqBeta _ leftInt rightInt⟩
                  | unitVal | boolVal _ | pair _ _ | lambda _ _ => cases rightTyped
              | unitVal | boolVal _ | pair _ _ | lambda _ _ => cases leftTyped
  | boolNot argTyped argIH =>
      cases argIH eqEnv with
      | inr hStepA =>
          obtain ⟨nextArg, hStep⟩ := hStepA
          exact Or.inr ⟨_, CoreStep.boolNotStep hStep⟩
      | inl hValA =>
          subst eqEnv
          cases hValA with
          | boolVal flag => exact Or.inr ⟨_, CoreStep.boolNotBeta flag⟩
          | unitVal | intVal _ _ _ | pair _ _ | lambda _ _ => cases argTyped
  | lambda _ _ _ =>
      exact Or.inl (IsCoreValue.lambda _ _)
  | app calleeTyped _ calleeIH argIH =>
      cases calleeIH eqEnv with
      | inr hStepC =>
          obtain ⟨nextCallee, hStep⟩ := hStepC
          exact Or.inr ⟨_, CoreStep.appCallee hStep⟩
      | inl hValC =>
          cases argIH eqEnv with
          | inr hStepA =>
              obtain ⟨nextArg, hStep⟩ := hStepA
              exact Or.inr ⟨_, CoreStep.appArg hValC hStep⟩
          | inl hValA =>
              subst eqEnv
              cases hValC with
              | lambda _ _ => exact Or.inr ⟨_, CoreStep.appBeta hValA⟩
              | unitVal | boolVal _ | intVal _ _ _ | pair _ _ => cases calleeTyped

/-- **Preservation Theorem** (first principles): taking a small step preserves
    the type of any closed `CoreTerm`. -/
theorem core_preservation
    {term nextTerm : CoreTerm}
    {termType : CoreType}
    (typed : CoreTermHasType [] term termType)
    (step : CoreStep term nextTerm) :
    CoreTermHasType [] nextTerm termType := by
  induction step generalizing termType with
  | pairLeft _ stepIH =>
      cases typed with
      | pair hLeft hRight => exact CoreTermHasType.pair (stepIH hLeft) hRight
  | pairRight _ _ stepIH =>
      cases typed with
      | pair hLeft hRight => exact CoreTermHasType.pair hLeft (stepIH hRight)
  | fstStep _ stepIH =>
      cases typed with
      | fst hBase => exact CoreTermHasType.fst (stepIH hBase)
  | fstBeta _ _ =>
      cases typed with
      | fst hBase =>
          cases hBase with
          | pair hLeft _ => exact hLeft
  | sndStep _ stepIH =>
      cases typed with
      | snd hBase => exact CoreTermHasType.snd (stepIH hBase)
  | sndBeta _ _ =>
      cases typed with
      | snd hBase =>
          cases hBase with
          | pair _ hRight => exact hRight
  | ifCond _ stepIH =>
      cases typed with
      | ifExpr hCond hThen hElse => exact CoreTermHasType.ifExpr (stepIH hCond) hThen hElse
  | ifTrue _ _ =>
      cases typed with
      | ifExpr _ hThen _ => exact hThen
  | ifFalse _ _ =>
      cases typed with
      | ifExpr _ _ hElse => exact hElse
  | letValue _ stepIH =>
      cases typed with
      | letExpr hVal hBody => exact CoreTermHasType.letExpr (stepIH hVal) hBody
  | letBeta _ =>
      cases typed with
      | letExpr hVal hBody =>
          exact core_subst_closed_preserves_type (prefixEnv := []) hBody hVal
  | intEqLeft _ stepIH =>
      cases typed with
      | intEq hLeft hRight => exact CoreTermHasType.intEq (stepIH hLeft) hRight
  | intEqRight _ _ stepIH =>
      cases typed with
      | intEq hLeft hRight => exact CoreTermHasType.intEq hLeft (stepIH hRight)
  | intEqBeta _ _ _ =>
      cases typed with
      | intEq _ _ => exact CoreTermHasType.boolVal [] _
  | boolNotStep _ stepIH =>
      cases typed with
      | boolNot hArg => exact CoreTermHasType.boolNot (stepIH hArg)
  | boolNotBeta _ =>
      cases typed with
      | boolNot _ => exact CoreTermHasType.boolVal [] _
  | appCallee _ stepIH =>
      cases typed with
      | app hCallee hArg => exact CoreTermHasType.app (stepIH hCallee) hArg
  | appArg _ _ stepIH =>
      cases typed with
      | app hCallee hArg => exact CoreTermHasType.app hCallee (stepIH hArg)
  | appBeta _ =>
      cases typed with
      | app hCallee hArg =>
          cases hCallee with
          | lambda _ hBody =>
              exact core_subst_closed_preserves_type (prefixEnv := []) hBody hArg

/-- **Headline Type Safety (`checked_never_stuck`)**: from any closed well-typed
    core expression, every multi-step reachable state is either a value or can
    take another step (never stuck). -/
theorem checked_never_stuck
    {startTerm reachedTerm : CoreTerm}
    {termType : CoreType}
    (typed : CoreTermHasType [] startTerm termType)
    (steps : CoreSteps startTerm reachedTerm) :
    CoreNotStuck reachedTerm := by
  induction steps with
  | refl _ => exact core_progress typed
  | step oneStep _ restIH =>
      exact restIH (core_preservation typed oneStep)

end BuriKernel.Verification.Cert
