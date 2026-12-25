import BuriKernel.Verification.ConstevalSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Constant Integer Evaluation Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.consteval.*`), which is called directly by
`crates/semantics/src/compiler/semantics/consteval.rs`:

1. `int_fits_i128_sound`: Hax-extracted `consteval.int_fits_i128` agrees
   exactly with `IntFitsI128Spec` for every Buri integer width (`I8..I128`,
   `U8..U128`).
2. `eval_int_binop_sound`: Whenever `consteval.eval_int_binop` returns
   `ok (.Some result)`, BOTH operands and `result` lie strictly inside
   `IntKindRange intKind`, division/remainder never divides by zero, and
   signed `MIN / -1` and `MIN % -1` are strictly rejected.
3. `eval_int_unop_sound`: Whenever `consteval.eval_int_unop` returns
   `ok (.Some result)`, `result` lies strictly inside `IntKindRange intKind`
   (signed negation rejects `MIN` and unsigned types; unsigned `BitNot` masks
   to the exact target bit width).
4. `eval_int_cmp_sound`: Hax-extracted `consteval.eval_int_cmp` agrees exactly
   with mathematical `Int` equality and order.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.cert buri_kernel.consteval
open BuriKernel.Verification.Cert
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Consteval

private theorem ok_i128_opt_inj {leftOpt rightOpt : core.option.Option Std.I128}
    (hEq : (ok leftOpt : RustM (core.option.Option Std.I128)) = ok rightOpt) :
    leftOpt = rightOpt := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem i128_min_val : (core.num.I128.MIN : Std.I128).val = -(2 ^ 127 : Int) := by
  unfold core.num.I128.MIN
  simp [IScalar.val, I128.rMin]

private theorem i128_max_val : (core.num.I128.MAX : Std.I128).val = (2 ^ 127 : Int) - 1 := by
  unfold core.num.I128.MAX
  simp [IScalar.val, I128.rMax]

private theorem i128_bounds (value : Std.I128) :
    -(2 ^ 127 : Int) ≤ value.val ∧ value.val ≤ (2 ^ 127 : Int) - 1 := by
  have hB := value.hBounds
  simp only [IScalarTy.numBits] at hB
  omega

private theorem i128_const_vals :
    ((-128)#i128 : Std.I128).val = -128 ∧
    (127#i128 : Std.I128).val = 127 ∧
    ((-32768)#i128 : Std.I128).val = -32768 ∧
    (32767#i128 : Std.I128).val = 32767 ∧
    ((-2147483648)#i128 : Std.I128).val = -2147483648 ∧
    (2147483647#i128 : Std.I128).val = 2147483647 ∧
    ((-9223372036854775808)#i128 : Std.I128).val = -9223372036854775808 ∧
    (9223372036854775807#i128 : Std.I128).val = 9223372036854775807 ∧
    (0#i128 : Std.I128).val = 0 ∧
    (255#i128 : Std.I128).val = 255 ∧
    (65535#i128 : Std.I128).val = 65535 ∧
    (4294967295#i128 : Std.I128).val = 4294967295 ∧
    (18446744073709551615#i128 : Std.I128).val = 18446744073709551615 := by
  decide

/-- Hax-extracted `consteval.int_fits_i128` holds if and only if `value` lies
    within the exact mathematical range of `intKind` (and `i128`). -/
theorem int_fits_i128_sound
    (intKind : IntKind) (value : Std.I128) :
    int_fits_i128 intKind value = ok true ↔ IntFitsI128Spec intKind value.val := by
  have hBounds := i128_bounds value
  have hMinVal := i128_min_val
  have hMaxVal := i128_max_val
  have ⟨hI8Min, hI8Max, hI16Min, hI16Max, hI32Min, hI32Max, hI64Min, hI64Max,
        hZero, hU8Max, hU16Max, hU32Max, hU64Max⟩ := i128_const_vals
  unfold int_fits_i128 int_kind_min int_kind_max_i128 IntFitsI128Spec IntKindRange
  cases intKind <;>
    simp only [bind_ok, ge_iff_le, IScalar.le_equiv, hMinVal, hMaxVal,
      hI8Min, hI8Max, hI16Min, hI16Max, hI32Min, hI32Max, hI64Min, hI64Max,
      hZero, hU8Max, hU16Max, hU32Max, hU64Max] <;>
    constructor <;>
    intro hCond
  all_goals
    first
    | (have hTrue := ok_bool_inj hCond
       simp only [Bool.and_eq_true, decide_eq_true_eq] at hTrue
       omega)
    | (apply congrArg ok
       simp only [Bool.and_eq_true, decide_eq_true_eq]
       omega)

private theorem int_fits_i128_total (intKind : IntKind) (value : Std.I128) :
    ∃ fits : Bool, int_fits_i128 intKind value = ok fits := by
  unfold int_fits_i128 int_kind_min int_kind_max_i128
  cases intKind <;> simp only [bind_ok] <;> exact ⟨_, rfl⟩

private theorem from_residual_option_none :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual
      Std.I128 none = ok none := by
  unfold core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual
  unfold core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionInfallible.from_residual
  rfl

private theorem check_post_fits_sound
    (intKind : IntKind) (candidate result : Std.I128)
    (hStep :
      (do
        let b ← int_fits_i128 intKind candidate
        if b = true then ok (some candidate)
        else ok none) = ok (some result)) :
    result = candidate ∧ IntKindRange intKind result.val := by
  obtain ⟨fits, hFitsEq⟩ := int_fits_i128_total intKind candidate
  rw [hFitsEq, bind_ok] at hStep
  cases fits
  · simp only [Bool.false_eq_true, ↓reduceIte] at hStep
    cases ok_i128_opt_inj hStep
  · simp only [↓reduceIte] at hStep
    have hRange : IntKindRange intKind candidate.val :=
      ((int_fits_i128_sound intKind candidate).mp hFitsEq).1
    have hEq : result = candidate := Option.some.inj (ok_i128_opt_inj hStep).symm
    subst hEq
    exact ⟨rfl, hRange⟩

private theorem checked_branch_fits_sound
    (intKind : IntKind) (maybeVal : core.option.Option Std.I128) (result : Std.I128)
    (hStep :
      (do
        let cf ← core.option.Option.Insts.CoreOpsTry_traitTry.branch maybeVal
        match cf with
        | core.ops.control_flow.ControlFlow.Continue val =>
          let b ← int_fits_i128 intKind val
          if b = true then ok (some val)
          else ok none
        | core.ops.control_flow.ControlFlow.Break residual =>
          core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual
            Std.I128 residual) = ok (some result)) :
    IntKindRange intKind result.val := by
  unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch at hStep
  unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch at hStep
  cases maybeVal with
  | none =>
    simp only [bind_ok, from_residual_option_none] at hStep
    cases ok_i128_opt_inj hStep
  | some val =>
    simp only [bind_ok] at hStep
    exact (check_post_fits_sound intKind val result hStep).2

/-- **Headline Constant-Evaluation Theorem (Binary Ops)**: Whenever Hax-extracted
    `consteval.eval_int_binop` folds a binary integer operation to `Some result`,
    both inputs and `result` are guaranteed to lie in `IntKindRange intKind`,
    division/remainder is never by zero, and signed `MIN / -1` / `MIN % -1`
    overflows are never folded. -/
theorem eval_int_binop_sound
    (binOp : IntBinOp) (intKind : IntKind) (lhs rhs result : Std.I128)
    (hEval : eval_int_binop binOp intKind lhs rhs = ok (core.option.Option.Some result)) :
    IntKindRange intKind lhs.val ∧
    IntKindRange intKind rhs.val ∧
    IntKindRange intKind result.val ∧
    ((binOp = .Div ∨ binOp = .Rem) → rhs ≠ 0#i128) ∧
    ((binOp = .Div ∨ binOp = .Rem) →
      int_kind_is_signed intKind = ok true →
      ∀ minVal, int_kind_min intKind = ok minVal → ¬ (lhs = minVal ∧ rhs = (-1)#i128)) := by
  unfold eval_int_binop at hEval
  obtain ⟨fitsLhs, hFitsLhs⟩ := int_fits_i128_total intKind lhs
  obtain ⟨fitsRhs, hFitsRhs⟩ := int_fits_i128_total intKind rhs
  rw [hFitsLhs, bind_ok, hFitsRhs, bind_ok] at hEval
  cases fitsLhs
  · simp only [Bool.false_and, Bool.false_eq_true, ↓reduceIte] at hEval
    cases ok_i128_opt_inj hEval
  cases fitsRhs
  · simp only [Bool.and_false, Bool.false_eq_true, ↓reduceIte] at hEval
    cases ok_i128_opt_inj hEval
  simp only [Bool.and_self, ↓reduceIte] at hEval
  have hLhsRange := ((int_fits_i128_sound intKind lhs).mp hFitsLhs).1
  have hRhsRange := ((int_fits_i128_sound intKind rhs).mp hFitsRhs).1
  cases binOp with
  | Add =>
    obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hEval
    exact ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
      (fun h => by rcases h with h | h <;> cases h),
      (fun h => by rcases h with h | h <;> cases h)⟩
  | Sub =>
    obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hEval
    exact ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
      (fun h => by rcases h with h | h <;> cases h),
      (fun h => by rcases h with h | h <;> cases h)⟩
  | Mul =>
    obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hEval
    exact ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
      (fun h => by rcases h with h | h <;> cases h),
      (fun h => by rcases h with h | h <;> cases h)⟩
  | BitAnd =>
    simp only [lift, bind_ok] at hEval
    exact ⟨hLhsRange, hRhsRange, (check_post_fits_sound intKind _ result hEval).2,
      (fun h => by rcases h with h | h <;> cases h),
      (fun h => by rcases h with h | h <;> cases h)⟩
  | BitOr =>
    simp only [lift, bind_ok] at hEval
    exact ⟨hLhsRange, hRhsRange, (check_post_fits_sound intKind _ result hEval).2,
      (fun h => by rcases h with h | h <;> cases h),
      (fun h => by rcases h with h | h <;> cases h)⟩
  | BitXor =>
    simp only [lift, bind_ok] at hEval
    exact ⟨hLhsRange, hRhsRange, (check_post_fits_sound intKind _ result hEval).2,
      (fun h => by rcases h with h | h <;> cases h),
      (fun h => by rcases h with h | h <;> cases h)⟩
  | Div =>
    obtain ⟨isSigned, hSignedEq, hAfterSigned⟩ := rustm_bind_eq_ok hEval
    obtain ⟨minVal, hMinEq, hAfterMin⟩ := rustm_bind_eq_ok hAfterSigned
    by_cases hZero : rhs = 0#i128
    · simp only [hZero, decide_true, Bool.true_or, ↓reduceIte] at hAfterMin
      cases ok_i128_opt_inj hAfterMin
    cases isSigned
    · simp only [hZero, decide_false, Bool.false_and, Bool.false_or, Bool.false_eq_true, ↓reduceIte] at hAfterMin
      obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
      refine ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
        fun _ => hZero, ?_⟩
      intro _ hTrue
      rw [hSignedEq] at hTrue
      cases ok_bool_inj hTrue
    · by_cases hEqMin : lhs = minVal
      · by_cases hNegOne : rhs = (-1)#i128
        · simp only [hZero, hEqMin, hNegOne, decide_true, Bool.and_true, Bool.or_true, ↓reduceIte] at hAfterMin
          cases ok_i128_opt_inj hAfterMin
        · simp only [hZero, hEqMin, hNegOne, decide_false, decide_true, Bool.and_false, Bool.or_false,
            Bool.false_eq_true, ↓reduceIte] at hAfterMin
          obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
          refine ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
            fun _ => hZero, ?_⟩
          intro _ _ minOther hMinOther ⟨_, hRhsNegOne⟩
          exact hNegOne hRhsNegOne
      · simp only [hZero, hEqMin, decide_false, Bool.and_false, Bool.false_and, Bool.or_false,
          Bool.false_eq_true, ↓reduceIte] at hAfterMin
        obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
        refine ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
          fun _ => hZero, ?_⟩
        intro _ _ minOther hMinOther ⟨hLhsMin, _⟩
        rw [hMinEq] at hMinOther
        have hMinSame : minVal = minOther := by
          have hOpt := congrArg Option.ofRustM hMinOther
          simpa [Option.ofRustM, RustM.match.ok] using hOpt
        subst hMinSame
        exact hEqMin hLhsMin
  | Rem =>
    obtain ⟨isSigned, hSignedEq, hAfterSigned⟩ := rustm_bind_eq_ok hEval
    obtain ⟨minVal, hMinEq, hAfterMin⟩ := rustm_bind_eq_ok hAfterSigned
    by_cases hZero : rhs = 0#i128
    · simp only [hZero, decide_true, Bool.true_or, ↓reduceIte] at hAfterMin
      cases ok_i128_opt_inj hAfterMin
    cases isSigned
    · simp only [hZero, decide_false, Bool.false_and, Bool.false_or, Bool.false_eq_true, ↓reduceIte] at hAfterMin
      obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
      refine ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
        fun _ => hZero, ?_⟩
      intro _ hTrue
      rw [hSignedEq] at hTrue
      cases ok_bool_inj hTrue
    · by_cases hEqMin : lhs = minVal
      · by_cases hNegOne : rhs = (-1)#i128
        · simp only [hZero, hEqMin, hNegOne, decide_true, Bool.and_true, Bool.or_true, ↓reduceIte] at hAfterMin
          cases ok_i128_opt_inj hAfterMin
        · simp only [hZero, hEqMin, hNegOne, decide_false, decide_true, Bool.and_false, Bool.or_false,
            Bool.false_eq_true, ↓reduceIte] at hAfterMin
          obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
          refine ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
            fun _ => hZero, ?_⟩
          intro _ _ minOther hMinOther ⟨_, hRhsNegOne⟩
          exact hNegOne hRhsNegOne
      · simp only [hZero, hEqMin, decide_false, Bool.and_false, Bool.false_and, Bool.or_false,
          Bool.false_eq_true, ↓reduceIte] at hAfterMin
        obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
        refine ⟨hLhsRange, hRhsRange, checked_branch_fits_sound intKind maybeVal result hRest,
          fun _ => hZero, ?_⟩
        intro _ _ minOther hMinOther ⟨hLhsMin, _⟩
        rw [hMinEq] at hMinOther
        have hMinSame : minVal = minOther := by
          have hOpt := congrArg Option.ofRustM hMinOther
          simpa [Option.ofRustM, RustM.match.ok] using hOpt
        subst hMinSame
        exact hEqMin hLhsMin

private theorem signed_bitnot_val (arg : Std.I128) :
    (~~~arg).val = -arg.val - 1 := by
  change (~~~arg.bv).toInt = -arg.bv.toInt - 1
  rw [BitVec.toInt_eq_toNat_cond, BitVec.toInt_eq_toNat_cond, BitVec.toNat_not]
  have hLt := arg.bv.isLt
  split <;> split <;> omega

private theorem unsigned_mask_range (rawBits : BitVec 128) (maskBits : BitVec 128)
    (maskLimit : Int)
    (hMaskSpec : 0 ≤ (rawBits &&& maskBits).toInt ∧ (rawBits &&& maskBits).toInt ≤ maskLimit) :
    0 ≤ (rawBits &&& maskBits).toInt ∧ (rawBits &&& maskBits).toInt ≤ maskLimit :=
  hMaskSpec

private theorem bv128_and_u8_range (rawBits : BitVec 128) :
    BitVec.sle 0#128 (rawBits &&& 255#128) ∧ BitVec.sle (rawBits &&& 255#128) 255#128 := by
  bv_decide

private theorem bv128_and_u16_range (rawBits : BitVec 128) :
    BitVec.sle 0#128 (rawBits &&& 65535#128) ∧ BitVec.sle (rawBits &&& 65535#128) 65535#128 := by
  bv_decide

private theorem bv128_and_u32_range (rawBits : BitVec 128) :
    BitVec.sle 0#128 (rawBits &&& 4294967295#128) ∧
    BitVec.sle (rawBits &&& 4294967295#128) 4294967295#128 := by
  bv_decide

private theorem bv128_and_u64_range (rawBits : BitVec 128) :
    BitVec.sle 0#128 (rawBits &&& 18446744073709551615#128) ∧
    BitVec.sle (rawBits &&& 18446744073709551615#128) 18446744073709551615#128 := by
  bv_decide

/-- **Headline Constant-Evaluation Theorem (Unary Ops)**: Whenever Hax-extracted
    `consteval.eval_int_unop` folds `Neg` or `BitNot` to `Some result`, `result`
    is guaranteed to lie inside `IntKindRange intKind`, signed `Neg` rejects
    `MIN` and unsigned types, and unsigned `BitNot` is width-masked. -/
theorem eval_int_unop_sound
    (unOp : IntUnOp) (intKind : IntKind) (arg result : Std.I128)
    (hEval : eval_int_unop unOp intKind arg = ok (core.option.Option.Some result)) :
    IntKindRange intKind arg.val ∧
    IntKindRange intKind result.val ∧
    (unOp = .Neg → int_kind_is_signed intKind = ok true) := by
  unfold eval_int_unop at hEval
  obtain ⟨fitsArg, hFitsArg⟩ := int_fits_i128_total intKind arg
  rw [hFitsArg, bind_ok] at hEval
  cases fitsArg
  · simp only [Bool.false_eq_true, ↓reduceIte] at hEval
    cases ok_i128_opt_inj hEval
  simp only [↓reduceIte] at hEval
  have hArgRange := ((int_fits_i128_sound intKind arg).mp hFitsArg).1
  cases unOp with
  | Neg =>
    obtain ⟨isSigned, hSignedEq, hAfterSigned⟩ := rustm_bind_eq_ok hEval
    obtain ⟨minVal, _, hAfterMin⟩ := rustm_bind_eq_ok hAfterSigned
    cases isSigned
    · simp only [Bool.false_eq_true, not_false_eq_true, decide_true, Bool.true_or, ↓reduceIte] at hAfterMin
      cases ok_i128_opt_inj hAfterMin
    · by_cases hEqMin : arg = minVal
      · simp only [hEqMin, decide_true, Bool.or_true, ↓reduceIte] at hAfterMin
        cases ok_i128_opt_inj hAfterMin
      · simp only [not_true_eq_false, hEqMin, decide_false, Bool.false_or, Bool.false_eq_true, ↓reduceIte] at hAfterMin
        obtain ⟨maybeVal, _, hRest⟩ := rustm_bind_eq_ok hAfterMin
        exact ⟨hArgRange, checked_branch_fits_sound intKind maybeVal result hRest, fun _ => hSignedEq⟩
  | BitNot =>
    have hNotVal := signed_bitnot_val arg
    cases intKind with
    | I8 | I16 | I32 | I64 | I128 =>
      simp only [lift, bind_ok] at hEval
      have hResEq := Option.some.inj (ok_i128_opt_inj hEval).symm
      subst hResEq
      refine ⟨hArgRange, ?_, fun hImp => by cases hImp⟩
      unfold IntKindRange at hArgRange ⊢
      omega
    | U8 =>
      simp only [lift, bind_ok] at hEval
      have hResEq := Option.some.inj (ok_i128_opt_inj hEval).symm
      subst hResEq
      refine ⟨hArgRange, ?_, fun hImp => by cases hImp⟩
      have ⟨hLo, hHi⟩ := bv128_and_u8_range (~~~arg.bv)
      have hLoInt := BitVec.sle_iff_toInt_le.mp hLo
      have hHiInt := BitVec.sle_iff_toInt_le.mp hHi
      have h0 : (0#128 : BitVec 128).toInt = 0 := by decide
      have hMax : (255#128 : BitVec 128).toInt = 255 := by decide
      change 0 ≤ ((~~~arg.bv) &&& 255#128).toInt ∧ ((~~~arg.bv) &&& 255#128).toInt ≤ 2 ^ 8 - 1
      omega
    | U16 =>
      simp only [lift, bind_ok] at hEval
      have hResEq := Option.some.inj (ok_i128_opt_inj hEval).symm
      subst hResEq
      refine ⟨hArgRange, ?_, fun hImp => by cases hImp⟩
      have ⟨hLo, hHi⟩ := bv128_and_u16_range (~~~arg.bv)
      have hLoInt := BitVec.sle_iff_toInt_le.mp hLo
      have hHiInt := BitVec.sle_iff_toInt_le.mp hHi
      have h0 : (0#128 : BitVec 128).toInt = 0 := by decide
      have hMax : (65535#128 : BitVec 128).toInt = 65535 := by decide
      change 0 ≤ ((~~~arg.bv) &&& 65535#128).toInt ∧ ((~~~arg.bv) &&& 65535#128).toInt ≤ 2 ^ 16 - 1
      omega
    | U32 =>
      simp only [lift, bind_ok] at hEval
      have hResEq := Option.some.inj (ok_i128_opt_inj hEval).symm
      subst hResEq
      refine ⟨hArgRange, ?_, fun hImp => by cases hImp⟩
      have ⟨hLo, hHi⟩ := bv128_and_u32_range (~~~arg.bv)
      have hLoInt := BitVec.sle_iff_toInt_le.mp hLo
      have hHiInt := BitVec.sle_iff_toInt_le.mp hHi
      have h0 : (0#128 : BitVec 128).toInt = 0 := by decide
      have hMax : (4294967295#128 : BitVec 128).toInt = 4294967295 := by decide
      change 0 ≤ ((~~~arg.bv) &&& 4294967295#128).toInt ∧
        ((~~~arg.bv) &&& 4294967295#128).toInt ≤ 2 ^ 32 - 1
      omega
    | U64 =>
      simp only [lift, bind_ok] at hEval
      have hResEq := Option.some.inj (ok_i128_opt_inj hEval).symm
      subst hResEq
      refine ⟨hArgRange, ?_, fun hImp => by cases hImp⟩
      have ⟨hLo, hHi⟩ := bv128_and_u64_range (~~~arg.bv)
      have hLoInt := BitVec.sle_iff_toInt_le.mp hLo
      have hHiInt := BitVec.sle_iff_toInt_le.mp hHi
      have h0 : (0#128 : BitVec 128).toInt = 0 := by decide
      have hMax : (18446744073709551615#128 : BitVec 128).toInt = 18446744073709551615 := by decide
      change 0 ≤ ((~~~arg.bv) &&& 18446744073709551615#128).toInt ∧
        ((~~~arg.bv) &&& 18446744073709551615#128).toInt ≤ 2 ^ 64 - 1
      omega
    | U128 =>
      cases ok_i128_opt_inj hEval

/-- Hax-extracted `consteval.eval_int_cmp` agrees exactly with mathematical
    equality and ordering on `Int`. -/
theorem eval_int_cmp_sound
    (cmpOp : IntCmpOp) (lhs rhs : Std.I128) :
    eval_int_cmp cmpOp lhs rhs = ok true ↔ IntCmpSpec cmpOp lhs.val rhs.val := by
  unfold eval_int_cmp IntCmpSpec
  cases cmpOp <;> constructor <;> intro hCond
  · have hEq : lhs = rhs := by simpa using ok_bool_inj hCond
    exact congrArg IScalar.val hEq
  · have hEq : lhs = rhs := IScalar.eq_of_val_eq hCond
    simp [hEq]
  · have hNe : lhs ≠ rhs := by simpa using ok_bool_inj hCond
    intro hValEq; exact hNe (IScalar.eq_of_val_eq hValEq)
  · have hNe : lhs ≠ rhs := fun hEq => hCond (congrArg IScalar.val hEq)
    simp [hNe]
  · have hLt : lhs < rhs := by simpa using ok_bool_inj hCond
    simpa [IScalar.lt_equiv] using hLt
  · have hLt : lhs < rhs := by simpa [IScalar.lt_equiv] using hCond
    simp [hLt]
  · have hLe : lhs <= rhs := by simpa using ok_bool_inj hCond
    simpa [IScalar.le_equiv] using hLe
  · have hLe : lhs <= rhs := by simpa [IScalar.le_equiv] using hCond
    simp [hLe]
  · have hGt : lhs > rhs := by simpa using ok_bool_inj hCond
    simpa [IScalar.lt_equiv] using hGt
  · have hGt : lhs > rhs := by simpa [IScalar.lt_equiv] using hCond
    simp [hGt]
  · have hGe : lhs >= rhs := by simpa using ok_bool_inj hCond
    simpa [IScalar.le_equiv] using hGe
  · have hGe : lhs >= rhs := by simpa [IScalar.le_equiv] using hCond
    simp [hGe]

end BuriKernel.Verification.Consteval
