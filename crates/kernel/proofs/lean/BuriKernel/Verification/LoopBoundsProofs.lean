import BuriKernel.Verification.LoopBoundsSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's LLVM Loop-Bounds & Overflow Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.loop_bounds.*`), called directly by
`crates/llvm/src/compiler/backend/llvm/{deferred.rs, versioned.rs}`:

1. `fits_i64_range_sound`: `[lo, hi]` accepted by `fits_i64_range` lies inside
   `[i64::MIN, i64::MAX]`.
2. `is_safe_i64_divisor_sound`: any divisor accepted by `is_safe_i64_divisor`
   is neither `0` nor `-1`, so truncated `i64` division never traps or overflows.
3. `fits_mul_i64_bounds_exact`: `fits_mul_i64_bounds c` returns exact `(low, high)`
   bounds characterizing when `x * c` fits in `i64` for every `x` in `i64`.
4. `step_no_overflow_sound`: whenever `verify_step_no_overflow init step count`
   returns `true`, every iteration `0 ≤ i < count` satisfies
   `i64::MIN ≤ init + step * i ≤ i64::MAX`.
5. `bounds_guard_implies_in_range`: whenever `verify_bounds_guarded base step count len`
   returns `true`, every iteration `0 ≤ i < count` satisfies
   `0 ≤ base + step * i < len`.
6. `linear_sum_no_overflow_sound`: whenever `verify_linear_sum_no_overflow`
   returns `true`, adding or subtracting up to `count` terms in `[term_lo, term_hi]`
   never overflows `i64`.
7. `deferred_max_trips_for_sums_sound`: `deferred_max_trips_for_sums` guarantees
   `trips * num_sums < 2^30` whenever `trips < most`.
8. `deferred_product_bounds_sound`: whenever `verify_deferred_product_bounds`
   returns `true`, every product `x * y` fits in `i64`.
9. `version_entry_guard_sound`: whenever `verify_version_entry_guard start limit`
   returns `true`, every iteration `start ≤ i < limit` is in `[0, limit)` and
   both `i + 1` and `i * i` fit in `i64`.
10. `interval_add_i64_sound`, `interval_sub_i64_sound`, `interval_mul_i64_sound`:
    checked interval addition, subtraction, and multiplication are sound over
    mathematical `Int` and guarantee the result fits in `i64`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.loop_bounds
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.LoopBounds

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem loop_const_vals :
    (I64_MIN : Std.I128).val = I64Min ∧
    (I64_MAX : Std.I128).val = I64Max ∧
    (0#i128 : Std.I128).val = 0 ∧
    (1#i128 : Std.I128).val = 1 ∧
    ((-1)#i128 : Std.I128).val = -1 := by
  unfold I64_MIN I64_MAX I64Min I64Max
  decide

private theorem deferred_term_limit_eq :
    DEFERRED_TERM_LIMIT = ok (4294967296#i128) := by
  unfold DEFERRED_TERM_LIMIT
  rfl

private theorem deferred_start_limit_eq :
    DEFERRED_START_LIMIT = ok (4611686018427387904#i128) := by
  unfold DEFERRED_START_LIMIT
  rfl

private theorem deferred_product_limit_eq :
    DEFERRED_PRODUCT_LIMIT = ok (2147483648#i128) := by
  unfold DEFERRED_PRODUCT_LIMIT
  rfl

private theorem deferred_sums_limit_eq :
    DEFERRED_SUMS_LIMIT = ok (1073741824#i128) := by
  unfold DEFERRED_SUMS_LIMIT
  rfl

private theorem version_count_limit_eq :
    VERSION_COUNT_LIMIT = ok (2147483648#u64) := by
  unfold VERSION_COUNT_LIMIT
  rfl

private theorem i128_checked_add_some {x y z : Std.I128}
    (hAdd : core.num.I128.checked_add x y = ok (core.option.Option.Some z)) :
    z.val = x.val + y.val := by
  simp only [core.num.I128.checked_add, core.num.I128.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_i128] at hAdd
  obtain ⟨⟨res, ov⟩, hOvOk, hAfter⟩ := rustm_bind_eq_ok hAdd
  have hPair := ok_val_inj hOvOk
  have hRes := (Prod.mk.inj hPair).1.symm
  have hOv := (Prod.mk.inj hPair).2.symm
  cases ov with
  | true => simp at hAfter
  | false =>
    simp at hAfter
    have hZ : z = res := hAfter.symm
    have hNoOv : (IScalar.overflowing_add x y).2 = false := hOv.symm
    simp only [IScalar.overflowing_add, BitVec.saddOverflow,
      Bool.or_eq_false_iff, decide_eq_false_iff_not] at hNoOv
    have h1 := not_lt.mp hNoOv.2
    have h2 := not_le.mp hNoOv.1
    rw [hZ, hRes]
    change (x.bv + y.bv).toInt = x.bv.toInt + y.bv.toInt
    rw [BitVec.toInt_add]
    exact Int.bmod_eq_of_le (by simpa [IScalarTy.numBits] using h1)
      (by simpa [IScalarTy.numBits] using h2)

private theorem i128_checked_sub_some {x y z : Std.I128}
    (hSub : core.num.I128.checked_sub x y = ok (core.option.Option.Some z)) :
    z.val = x.val - y.val := by
  simp only [core.num.I128.checked_sub, core.num.I128.overflowing_sub,
    rust_primitives.arithmetic.overflowing_sub_i128] at hSub
  obtain ⟨⟨res, ov⟩, hOvOk, hAfter⟩ := rustm_bind_eq_ok hSub
  have hPair := ok_val_inj hOvOk
  have hRes := (Prod.mk.inj hPair).1.symm
  have hOv := (Prod.mk.inj hPair).2.symm
  cases ov with
  | true => simp at hAfter
  | false =>
    simp at hAfter
    have hZ : z = res := hAfter.symm
    have hNoOv := hOv.symm
    simp only [IScalarTy.numBits, decide_eq_false_iff_not, not_not] at hNoOv
    rw [hZ, hRes]
    change (BitVec.ofInt 128 (x.val - y.val)).toInt = x.val - y.val
    rw [BitVec.toInt_ofInt]
    exact Int.bmod_eq_of_le (by omega) (by omega)

private theorem i128_checked_mul_some {x y z : Std.I128}
    (hMul : core.num.I128.checked_mul x y = ok (core.option.Option.Some z)) :
    z.val = x.val * y.val := by
  simp only [core.num.I128.checked_mul, core.num.I128.overflowing_mul,
    rust_primitives.arithmetic.overflowing_mul_i128] at hMul
  obtain ⟨⟨res, ov⟩, hOvOk, hAfter⟩ := rustm_bind_eq_ok hMul
  have hPair := ok_val_inj hOvOk
  have hRes := (Prod.mk.inj hPair).1.symm
  have hOv := (Prod.mk.inj hPair).2.symm
  cases ov with
  | true => simp at hAfter
  | false =>
    simp at hAfter
    have hZ : z = res := hAfter.symm
    have hNoOv := hOv.symm
    simp only [IScalarTy.numBits, decide_eq_false_iff_not, not_not] at hNoOv
    rw [hZ, hRes]
    change (BitVec.ofInt 128 (x.val * y.val)).toInt = x.val * y.val
    rw [BitVec.toInt_ofInt]
    exact Int.bmod_eq_of_le (by omega) (by omega)

private theorem i128_div_ok_val {x y q : Std.I128}
    (hYNe : y.val ≠ 0) (hNotOv : ¬(x.val = -(2 ^ 127 : Int) ∧ y.val = -1))
    (hDiv : x / y = ok q) :
    q.val = x.val.tdiv y.val := by
  have hMin : IScalar.min .I128 = -(2 ^ 127 : Int) := by
    simp [I128.min, I128.numBits]
  obtain ⟨z, hZOk, hZVal⟩ := IScalar.div_spec (x := x) (y := y) hYNe (by rw [hMin]; exact hNotOv)
  have hEq : q = z := ok_val_inj (hDiv.symm.trans hZOk)
  rw [hEq, hZVal]

private theorem i128_checked_div_spec {x y : Std.I128} {o : core.option.Option Std.I128}
    (hDiv : core.num.I128.checked_div x y = ok o) :
    match o with
    | none => y.val = 0 ∨ (x.val = -(2 ^ 127 : Int) ∧ y.val = -1)
    | some q => y.val ≠ 0 ∧ q.val = x.val.tdiv y.val := by
  unfold core.num.I128.checked_div at hDiv
  have h0 : (0#i128 : Std.I128).val = 0 := by decide
  have hNeg1 : ((-1)#i128 : Std.I128).val = -1 := by decide
  have hMin : (core.num.I128.MIN : Std.I128).val = -(2 ^ 127 : Int) := by
    unfold core.num.I128.MIN
    simp [IScalar.val, I128.rMin]
  by_cases hZero : y = 0#i128
  · simp only [hZero, ↓reduceIte] at hDiv
    have hEq := ok_val_inj hDiv
    subst hEq
    left
    rw [hZero, h0]
  · simp only [hZero, ↓reduceIte] at hDiv
    have hYNe : y.val ≠ 0 := by
      intro hV
      apply hZero
      exact (IScalar.eq_equiv y 0#i128).mpr (by rw [hV, h0])
    by_cases hXMin : x = core.num.I128.MIN
    · simp only [hXMin, ↓reduceIte] at hDiv
      by_cases hYNeg1 : y = (-1)#i128
      · simp only [hYNeg1, ↓reduceIte] at hDiv
        have hEq := ok_val_inj hDiv
        subst hEq
        right
        exact ⟨by rw [hXMin, hMin], by rw [hYNeg1, hNeg1]⟩
      · simp only [hYNeg1, ↓reduceIte] at hDiv
        have hYNeNeg1 : y.val ≠ -1 := by
          intro hV
          apply hYNeg1
          exact (IScalar.eq_equiv y (-1)#i128).mpr (by rw [hV, hNeg1])
        obtain ⟨q, hDivOk, hAfter⟩ := rustm_bind_eq_ok hDiv
        have hEq := ok_val_inj hAfter
        subst hEq
        rw [← hXMin] at hDivOk
        exact ⟨hYNe, i128_div_ok_val hYNe (fun ⟨_, h⟩ => hYNeNeg1 h) hDivOk⟩
    · simp only [hXMin, ↓reduceIte] at hDiv
      have hXNeMin : x.val ≠ -(2 ^ 127 : Int) := by
        intro hV
        apply hXMin
        exact (IScalar.eq_equiv x core.num.I128.MIN).mpr (by rw [hV, hMin])
      obtain ⟨q, hDivOk, hAfter⟩ := rustm_bind_eq_ok hDiv
      have hEq := ok_val_inj hAfter
      subst hEq
      exact ⟨hYNe, i128_div_ok_val hYNe (fun ⟨h, _⟩ => hXNeMin h) hDivOk⟩

private theorem min_i128_spec (x y : Std.I128) :
    ∃ m : Std.I128, min_i128 x y = ok m ∧ m.val = min x.val y.val := by
  unfold min_i128
  by_cases hLt : x < y
  · refine ⟨x, by simp [hLt], ?_⟩
    have hV : x.val < y.val := (IScalar.lt_equiv x y).mp hLt
    omega
  · refine ⟨y, by simp [hLt], ?_⟩
    have hV : ¬ x.val < y.val := fun h => hLt ((IScalar.lt_equiv x y).mpr h)
    omega

private theorem max_i128_spec (x y : Std.I128) :
    ∃ m : Std.I128, max_i128 x y = ok m ∧ m.val = max x.val y.val := by
  unfold max_i128
  by_cases hGt : x > y
  · refine ⟨x, by simp [hGt], ?_⟩
    have hV : y.val < x.val := (IScalar.lt_equiv y x).mp hGt
    omega
  · refine ⟨y, by simp [hGt], ?_⟩
    have hV : ¬ y.val < x.val := fun h => hGt ((IScalar.lt_equiv y x).mpr h)
    omega

/-- **Theorem 1 (`fits_i64_range_sound`)**:
    Whenever `fits_i64_range lo hi = ok true`, every integer `x` in `[lo, hi]`
    lies inside `[i64::MIN, i64::MAX]`. -/
theorem fits_i64_range_sound (lo hi : Std.I128)
    (hFits : fits_i64_range lo hi = ok true) :
    lo.val ≤ hi.val ∧ ∀ x : Int, lo.val ≤ x → x ≤ hi.val → InI64Range x := by
  have ⟨hMin, hMax, _, _, _⟩ := loop_const_vals
  unfold fits_i64_range at hFits
  have hB := ok_val_inj hFits
  simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le, IScalar.le_equiv,
    hMin, hMax] at hB
  refine ⟨hB.1.1, fun x hLo hHi => ?_⟩
  unfold InI64Range
  omega

/-- **Theorem 2 (`is_safe_i64_divisor_sound`)**:
    Whenever `is_safe_i64_divisor c = ok true`, `c` is neither `0` nor `-1`, so
    truncated division `x.tdiv c` stays inside `[i64::MIN, i64::MAX]` for every
    `x` in `[i64::MIN, i64::MAX]`. -/
theorem is_safe_i64_divisor_sound (c : Std.I128)
    (hSafe : is_safe_i64_divisor c = ok true) :
    c.val ≠ 0 ∧ c.val ≠ -1 ∧
      ∀ x : Int, InI64Range x → InI64Range (x.tdiv c.val) := by
  have ⟨_, _, h0, _, hNeg1⟩ := loop_const_vals
  unfold is_safe_i64_divisor at hSafe
  have hB := ok_val_inj hSafe
  simp only [Bool.and_eq_true, bne_iff_ne, ne_eq] at hB
  have hNe0 : c.val ≠ 0 := by
    intro hEq
    apply hB.1
    exact (IScalar.eq_equiv c 0#i128).mpr (by rw [hEq, h0])
  have hNeNeg1 : c.val ≠ -1 := by
    intro hEq
    apply hB.2
    exact (IScalar.eq_equiv c (-1)#i128).mpr (by rw [hEq, hNeg1])
  refine ⟨hNe0, hNeNeg1, fun x ⟨hXLo, hXHi⟩ => ?_⟩
  unfold InI64Range I64Min I64Max at *
  by_cases hC1 : c.val = 1
  · rw [hC1, Int.tdiv_one]
    omega
  · have hAbsGe2 : 2 ≤ c.val.natAbs := by omega
    have hLe : (x.tdiv c.val).natAbs ≤ x.natAbs / c.val.natAbs := by
      rw [Int.natAbs_tdiv]
      exact Nat.le_refl _
    have hDivLe : x.natAbs / c.val.natAbs ≤ x.natAbs / 2 :=
      Nat.div_le_div_left hAbsGe2 (by omega)
    have hXNat : x.natAbs ≤ 2 ^ 63 := by omega
    have hBound : (x.tdiv c.val).natAbs ≤ 2 ^ 62 := by omega
    omega

private theorem mul_le_of_le_tdiv_pos {x c B : Int} (hC : 0 < c) (hB : 0 ≤ B)
    (hX : x ≤ B.tdiv c) : x * c ≤ B := by
  have h1 : x * c ≤ B.tdiv c * c := Int.mul_le_mul_of_nonneg_right hX (by omega)
  have hRem : 0 ≤ B.tmod c := Int.tmod_nonneg c hB
  have hEq := Int.mul_tdiv_add_tmod B c
  have hMul : B.tdiv c * c = c * B.tdiv c := Int.mul_comm _ _
  omega

private theorem le_tdiv_pos_of_mul_le {x c B : Int} (hC : 0 < c)
    (hMul : x * c ≤ B) : x ≤ B.tdiv c := by
  by_contra hNot
  have hGt : B.tdiv c + 1 ≤ x := by omega
  have h1 : (B.tdiv c + 1) * c ≤ x * c := Int.mul_le_mul_of_nonneg_right hGt (by omega)
  have hRem : B.tmod c < c := Int.tmod_lt_of_pos B hC
  have hEq := Int.mul_tdiv_add_tmod B c
  have hExpand : (B.tdiv c + 1) * c = c * B.tdiv c + c := by
    rw [Int.add_mul, Int.one_mul, Int.mul_comm]
  omega

private theorem mul_ge_of_ge_tdiv_neg_dividend {x c B : Int} (hC : 0 < c) (hB : B ≤ 0)
    (hX : B.tdiv c ≤ x) : B ≤ x * c := by
  have h1 : B.tdiv c * c ≤ x * c := Int.mul_le_mul_of_nonneg_right hX (by omega)
  have hRemPos : 0 ≤ (-B).tmod c := Int.tmod_nonneg c (by omega)
  have hRem : B.tmod c ≤ 0 := by
    rw [Int.neg_tmod] at hRemPos
    omega
  have hEq := Int.mul_tdiv_add_tmod B c
  have hMul : B.tdiv c * c = c * B.tdiv c := Int.mul_comm _ _
  omega

private theorem ge_tdiv_neg_dividend_of_mul_ge {x c B : Int} (hC : 0 < c)
    (hMul : B ≤ x * c) : B.tdiv c ≤ x := by
  by_contra hNot
  have hLt : x ≤ B.tdiv c - 1 := by omega
  have h1 : x * c ≤ (B.tdiv c - 1) * c := Int.mul_le_mul_of_nonneg_right hLt (by omega)
  have hRem : -c < B.tmod c := by
    have hNat : (B.tmod c).natAbs < c.natAbs := by
      rw [Int.natAbs_tmod]
      exact Nat.mod_lt _ (by omega)
    omega
  have hEq := Int.mul_tdiv_add_tmod B c
  have hExpand : (B.tdiv c - 1) * c = c * B.tdiv c - c := by
    rw [Int.sub_mul, Int.one_mul, Int.mul_comm]
  omega

/-- **Theorem 3 (`fits_mul_i64_bounds_exact`)**:
    `fits_mul_i64_bounds c` returns exact `(low, high)` bounds in `[i64::MIN, i64::MAX]`
    such that for every `x` in `[i64::MIN, i64::MAX]`, `low ≤ x ≤ high` holds if and
    only if `x * c` fits in `[i64::MIN, i64::MAX]`. -/
theorem fits_mul_i64_bounds_exact (c low high : Std.I128)
    (hFits : fits_mul_i64_bounds c = ok (low, high)) :
    I64Min ≤ low.val ∧ high.val ≤ I64Max ∧
      ∀ x : Int, InI64Range x →
        ((low.val ≤ x ∧ x ≤ high.val) ↔ InI64Range (x * c.val)) := by
  have ⟨hMin, hMax, h0, _, _⟩ := loop_const_vals
  unfold fits_mul_i64_bounds at hFits
  obtain ⟨oMin, hDivMin, hRest1⟩ := rustm_bind_eq_ok hFits
  obtain ⟨oMax, hDivMax, hRest2⟩ := rustm_bind_eq_ok hRest1
  have hSpecMin := i128_checked_div_spec hDivMin
  have hSpecMax := i128_checked_div_spec hDivMax
  cases oMin with
  | none =>
    simp only [hMin, I64Min] at hSpecMin
    have hC0 : c.val = 0 := by omega
    have hPair := ok_val_inj hRest2
    have hLow := (Prod.mk.inj hPair).1.symm
    have hHigh := (Prod.mk.inj hPair).2.symm
    subst hLow; subst hHigh
    refine ⟨by rw [hMin], by rw [hMax], fun x ⟨hXLo, hXHi⟩ => ?_⟩
    rw [hMin, hMax, hC0, Int.mul_zero]
    unfold InI64Range I64Min I64Max at *
    constructor <;> intro _ <;> omega
  | some qMin =>
    cases oMax with
    | none =>
      simp only [hMax, I64Max] at hSpecMax
      have hC0 : c.val = 0 := by omega
      have hPair := ok_val_inj hRest2
      have hLow := (Prod.mk.inj hPair).1.symm
      have hHigh := (Prod.mk.inj hPair).2.symm
      subst hLow; subst hHigh
      refine ⟨by rw [hMin], by rw [hMax], fun x ⟨hXLo, hXHi⟩ => ?_⟩
      rw [hMin, hMax, hC0, Int.mul_zero]
      unfold InI64Range I64Min I64Max at *
      constructor <;> intro _ <;> omega
    | some qMax =>
      simp only [] at hSpecMin hSpecMax hRest2
      have hCNe0 : c.val ≠ 0 := hSpecMin.1
      have hQMinVal : qMin.val = I64Min.tdiv c.val := by rw [hSpecMin.2, hMin]
      have hQMaxVal : qMax.val = I64Max.tdiv c.val := by rw [hSpecMax.2, hMax]
      by_cases hNeg : c < 0#i128
      · simp only [hNeg, ↓reduceIte] at hRest2
        have hCNeg : c.val < 0 := by
          have h := (IScalar.lt_equiv c 0#i128).mp hNeg
          omega
        set d : Int := -c.val
        have hDPos : 0 < d := by omega
        have hQMaxEq : qMax.val = (-I64Max).tdiv d := by
          rw [hQMaxVal]
          have hC : c.val = -d := by omega
          rw [hC, Int.tdiv_neg, Int.neg_tdiv]
        have hQMinEq : qMin.val = (-I64Min).tdiv d := by
          rw [hQMinVal]
          have hC : c.val = -d := by omega
          rw [hC, Int.tdiv_neg, Int.neg_tdiv]
        have hQMaxGeMin : I64Min ≤ qMax.val := by
          rw [hQMaxEq]
          have hNat : ((-I64Max).tdiv d).natAbs ≤ (-I64Max).natAbs := by
            rw [Int.natAbs_tdiv]
            exact Nat.div_le_self _ _
          unfold I64Min I64Max at *
          omega
        by_cases hGtMax : qMin > I64_MAX
        · simp only [hGtMax, ↓reduceIte] at hRest2
          have hPair := ok_val_inj hRest2
          have hLow := (Prod.mk.inj hPair).1.symm
          have hHigh := (Prod.mk.inj hPair).2.symm
          subst hLow; subst hHigh
          have hQMinGt : I64Max < qMin.val := by
            have h := (IScalar.lt_equiv I64_MAX qMin).mp hGtMax
            rw [hMax] at h
            exact h
          refine ⟨hQMaxGeMin, by rw [hMax], fun x ⟨_, hXHi⟩ => ?_⟩
          rw [hMax]
          unfold InI64Range
          constructor
          · intro ⟨hLo, hHi⟩
            have hUpper : x * c.val ≤ I64Max := by
              have hNegProd : -I64Max ≤ x * d :=
                mul_ge_of_ge_tdiv_neg_dividend hDPos (by unfold I64Max; omega)
                  (by rw [← hQMaxEq]; exact hLo)
              have hC : x * c.val = -(x * d) := by
                have : c.val = -d := by omega
                rw [this, Int.mul_neg]
              omega
            have hLower : I64Min ≤ x * c.val := by
              have hPosProd : x * d ≤ -I64Min :=
                mul_le_of_le_tdiv_pos hDPos (by unfold I64Min; omega)
                  (by rw [← hQMinEq]; omega)
              have hC : x * c.val = -(x * d) := by
                have : c.val = -d := by omega
                rw [this, Int.mul_neg]
              omega
            exact ⟨hLower, hUpper⟩
          · intro ⟨_, hUpper⟩
            refine ⟨?_, hXHi⟩
            rw [hQMaxEq]
            have hNegProd : -I64Max ≤ x * d := by
              have : c.val = -d := by omega
              rw [this, Int.mul_neg] at hUpper
              omega
            exact ge_tdiv_neg_dividend_of_mul_ge hDPos hNegProd
        · simp only [hGtMax, ↓reduceIte] at hRest2
          have hQMinLe : qMin.val ≤ I64Max := by
            have h : ¬ I64_MAX.val < qMin.val :=
              fun hlt => hGtMax ((IScalar.lt_equiv I64_MAX qMin).mpr hlt)
            rw [hMax] at h
            omega
          have hPair := ok_val_inj hRest2
          have hLow := (Prod.mk.inj hPair).1.symm
          have hHigh := (Prod.mk.inj hPair).2.symm
          subst hLow; subst hHigh
          refine ⟨hQMaxGeMin, hQMinLe, fun x _ => ?_⟩
          unfold InI64Range
          constructor
          · intro ⟨hLo, hHi⟩
            have hUpper : x * c.val ≤ I64Max := by
              have hNegProd : -I64Max ≤ x * d :=
                mul_ge_of_ge_tdiv_neg_dividend hDPos (by unfold I64Max; omega)
                  (by rw [← hQMaxEq]; exact hLo)
              have hC : x * c.val = -(x * d) := by
                have : c.val = -d := by omega
                rw [this, Int.mul_neg]
              omega
            have hLower : I64Min ≤ x * c.val := by
              have hPosProd : x * d ≤ -I64Min :=
                mul_le_of_le_tdiv_pos hDPos (by unfold I64Min; omega)
                  (by rw [← hQMinEq]; exact hHi)
              have hC : x * c.val = -(x * d) := by
                have : c.val = -d := by omega
                rw [this, Int.mul_neg]
              omega
            exact ⟨hLower, hUpper⟩
          · intro ⟨hLower, hUpper⟩
            constructor
            · rw [hQMaxEq]
              have hNegProd : -I64Max ≤ x * d := by
                have : c.val = -d := by omega
                rw [this, Int.mul_neg] at hUpper
                omega
              exact ge_tdiv_neg_dividend_of_mul_ge hDPos hNegProd
            · rw [hQMinEq]
              have hPosProd : x * d ≤ -I64Min := by
                have : c.val = -d := by omega
                rw [this, Int.mul_neg] at hLower
                omega
              exact le_tdiv_pos_of_mul_le hDPos hPosProd
      · simp only [hNeg, ↓reduceIte] at hRest2
        have hCPos : 0 < c.val := by
          have h : ¬ c.val < (0#i128 : Std.I128).val :=
            fun hlt => hNeg ((IScalar.lt_equiv c 0#i128).mpr hlt)
          omega
        have hQMinGe : I64Min ≤ qMin.val := by
          rw [hQMinVal]
          have hNat : (I64Min.tdiv c.val).natAbs ≤ I64Min.natAbs := by
            rw [Int.natAbs_tdiv]
            exact Nat.div_le_self _ _
          unfold I64Min at *
          omega
        have hQMaxLe : qMax.val ≤ I64Max := by
          rw [hQMaxVal]
          have hNat : (I64Max.tdiv c.val).natAbs ≤ I64Max.natAbs := by
            rw [Int.natAbs_tdiv]
            exact Nat.div_le_self _ _
          unfold I64Max at *
          omega
        have hPair := ok_val_inj hRest2
        have hLow := (Prod.mk.inj hPair).1.symm
        have hHigh := (Prod.mk.inj hPair).2.symm
        subst hLow; subst hHigh
        refine ⟨hQMinGe, hQMaxLe, fun x _ => ?_⟩
        unfold InI64Range
        constructor
        · intro ⟨hLo, hHi⟩
          exact ⟨
            mul_ge_of_ge_tdiv_neg_dividend hCPos (by unfold I64Min; omega)
              (by rw [← hQMinVal]; exact hLo),
            mul_le_of_le_tdiv_pos hCPos (by unfold I64Max; omega)
              (by rw [← hQMaxVal]; exact hHi)
          ⟩
        · intro ⟨hLower, hUpper⟩
          exact ⟨
            by rw [hQMinVal]; exact ge_tdiv_neg_dividend_of_mul_ge hCPos hLower,
            by rw [hQMaxVal]; exact le_tdiv_pos_of_mul_le hCPos hUpper
          ⟩

private theorem affine_between_endpoints (base step lastI i : Int)
    (hI0 : 0 ≤ i) (hILast : i ≤ lastI) :
    min base (base + step * lastI) ≤ base + step * i ∧
      base + step * i ≤ max base (base + step * lastI) := by
  by_cases hStep : 0 ≤ step
  · have h1 : 0 ≤ step * i := Int.mul_nonneg hStep hI0
    have h2 : step * i ≤ step * lastI := Int.mul_le_mul_of_nonneg_left hILast hStep
    omega
  · have hNeg : step ≤ 0 := by omega
    have h1 : step * i ≤ 0 := Int.mul_nonpos_of_nonpos_of_nonneg hNeg hI0
    have h2 : step * lastI ≤ step * i := Int.mul_le_mul_of_nonpos_left hNeg hILast
    omega

/-- **Theorem 4 (`step_no_overflow_sound`)**:
    Whenever `verify_step_no_overflow init step count = ok true`, for EVERY
    mathematical integer iteration `0 ≤ i < count`, `init + step * i` lies
    strictly within `[i64::MIN, i64::MAX]`. -/
theorem step_no_overflow_sound (init step count : Std.I128)
    (hGuard : verify_step_no_overflow init step count = ok true) :
    ∀ i : Int, 0 ≤ i → i < count.val → InI64Range (init.val + step.val * i) := by
  have ⟨_, _, h0, h1, _⟩ := loop_const_vals
  unfold verify_step_no_overflow at hGuard
  obtain ⟨oSub, hSub, hRest1⟩ := rustm_bind_eq_ok hGuard
  cases oSub with
  | none =>
    cases ok_val_inj hRest1
  | some lastI =>
    have hLastI := i128_checked_sub_some hSub
    rw [h1] at hLastI
    by_cases hNeg : lastI < 0#i128
    · simp only [hNeg, ↓reduceIte] at hRest1
      have hCount0 := ok_val_inj hRest1
      simp only [decide_eq_true_eq] at hCount0
      intro i hI0 hILt
      rw [hCount0, h0] at hILt
      omega
    · simp only [hNeg, ↓reduceIte] at hRest1
      obtain ⟨oMul, hMul, hRest2⟩ := rustm_bind_eq_ok hRest1
      cases oMul with
      | none => cases ok_val_inj hRest2
      | some delta =>
        have hDelta := i128_checked_mul_some hMul
        obtain ⟨oAdd, hAdd, hRest3⟩ := rustm_bind_eq_ok hRest2
        cases oAdd with
        | none => cases ok_val_inj hRest3
        | some lastVal =>
          have hLastVal := i128_checked_add_some hAdd
          obtain ⟨b1, hFits1, hRest4⟩ := rustm_bind_eq_ok hRest3
          obtain ⟨b2, hFits2, hRest5⟩ := rustm_bind_eq_ok hRest4
          have hAnd := ok_val_inj hRest5
          simp only [Bool.and_eq_true] at hAnd
          rcases hAnd with ⟨rfl, rfl⟩
          have hInitOk := (fits_i64_range_sound init init hFits1).2 init.val (le_refl _) (le_refl _)
          have hLastOk := (fits_i64_range_sound lastVal lastVal hFits2).2 lastVal.val (le_refl _) (le_refl _)
          intro i hI0 hILt
          have hILast : i ≤ lastI.val := by omega
          have hBet := affine_between_endpoints init.val step.val lastI.val i hI0 hILast
          unfold InI64Range at *
          omega

/-- **Theorem 5 (`bounds_guard_implies_in_range`)**:
    Whenever `verify_bounds_guarded base step count len = ok true`, for EVERY
    mathematical integer iteration `0 ≤ i < count`, the array index
    `base + step * i` satisfies `0 ≤ base + step * i < len`. -/
theorem bounds_guard_implies_in_range (base step count len : Std.I128)
    (hGuard : verify_bounds_guarded base step count len = ok true) :
    ∀ i : Int, 0 ≤ i → i < count.val →
      0 ≤ base.val + step.val * i ∧ base.val + step.val * i < len.val := by
  have ⟨_, _, h0, h1, _⟩ := loop_const_vals
  unfold verify_bounds_guarded at hGuard
  obtain ⟨oSub, hSub, hRest1⟩ := rustm_bind_eq_ok hGuard
  cases oSub with
  | none =>
    cases ok_val_inj hRest1
  | some lastI =>
    have hLastI := i128_checked_sub_some hSub
    rw [h1] at hLastI
    by_cases hNeg : lastI < 0#i128
    · simp only [hNeg, ↓reduceIte] at hRest1
      have hB := ok_val_inj hRest1
      simp only [Bool.and_eq_true, decide_eq_true_eq] at hB
      intro i hI0 hILt
      rw [hB.1, h0] at hILt
      omega
    · simp only [hNeg, ↓reduceIte] at hRest1
      obtain ⟨oMul, hMul, hRest2⟩ := rustm_bind_eq_ok hRest1
      cases oMul with
      | none => cases ok_val_inj hRest2
      | some delta =>
        have hDelta := i128_checked_mul_some hMul
        obtain ⟨oAdd, hAdd, hRest3⟩ := rustm_bind_eq_ok hRest2
        cases oAdd with
        | none => cases ok_val_inj hRest3
        | some lastIdx =>
          have hLastIdx := i128_checked_add_some hAdd
          have hB := ok_val_inj hRest3
          simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le,
            IScalar.le_equiv, IScalar.lt_equiv, h0] at hB
          intro i hI0 hILt
          have hILast : i ≤ lastI.val := by omega
          have hBet := affine_between_endpoints base.val step.val lastI.val i hI0 hILast
          omega

/-- **Theorem 6 (`linear_sum_no_overflow_sound`)**:
    Whenever `verify_linear_sum_no_overflow start term_lo term_hi count = ok true`,
    adding or subtracting up to `count` terms bounded by `[term_lo, term_hi]`
    never leaves `[i64::MIN, i64::MAX]`. -/
theorem linear_sum_no_overflow_sound (start term_lo term_hi count : Std.I128)
    (hGuard : verify_linear_sum_no_overflow start term_lo term_hi count = ok true) :
    ∀ k acc : Int, 0 ≤ k → k ≤ count.val →
      k * term_lo.val ≤ acc → acc ≤ k * term_hi.val →
      InI64Range (start.val + acc) ∧ InI64Range (start.val - acc) := by
  have ⟨_, _, h0, _, _⟩ := loop_const_vals
  unfold verify_linear_sum_no_overflow at hGuard
  rw [deferred_start_limit_eq, deferred_term_limit_eq, deferred_sums_limit_eq] at hGuard
  simp only [bind_ok] at hGuard
  have hNegStart : -. (4611686018427387904#i128 : Std.I128) = ok ((-4611686018427387904)#i128) :=
    rfl
  have hNegTerm : -. (4294967296#i128 : Std.I128) = ok ((-4294967296)#i128) :=
    rfl
  rw [hNegStart, hNegTerm] at hGuard
  simp only [bind_ok] at hGuard
  have hB := ok_val_inj hGuard
  have hC1 : (4611686018427387904#i128 : Std.I128).val = 4611686018427387904 := by decide
  have hC2 : ((-4611686018427387904)#i128 : Std.I128).val = -4611686018427387904 := by decide
  have hC3 : (4294967296#i128 : Std.I128).val = 4294967296 := by decide
  have hC4 : ((-4294967296)#i128 : Std.I128).val = -4294967296 := by decide
  have hC5 : (1073741824#i128 : Std.I128).val = 1073741824 := by decide
  simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le,
    IScalar.le_equiv, IScalar.lt_equiv, h0, hC1, hC2, hC3, hC4, hC5] at hB
  intro k acc hK0 hKLe hAccLo hAccHi
  have hKBound : k ≤ 1073741823 := by omega
  have hLo1 : k * (-4294967296) ≤ k * term_lo.val :=
    Int.mul_le_mul_of_nonneg_left (by omega) hK0
  have hLo2 : 1073741823 * (-4294967296) ≤ k * (-4294967296) :=
    Int.mul_le_mul_of_nonpos_right hKBound (by omega)
  have hHi1 : k * term_hi.val ≤ k * 4294967295 :=
    Int.mul_le_mul_of_nonneg_left (by omega) hK0
  have hHi2 : k * 4294967295 ≤ 1073741823 * 4294967295 :=
    Int.mul_le_mul_of_nonneg_right hKBound (by omega)
  unfold InI64Range I64Min I64Max
  constructor <;> constructor <;> omega

/-- **Theorem 7 (`deferred_max_trips_for_sums_sound`)**:
    Whenever `deferred_max_trips_for_sums num_sums = ok (.Some most)`, `num_sums > 0`
    and any trip count `0 ≤ trips < most` keeps `trips * num_sums < 2^30`. -/
theorem deferred_max_trips_for_sums_sound (num_sums : Std.U64) (most : Std.I128)
    (hDiv : deferred_max_trips_for_sums num_sums = ok (core.option.Option.Some most)) :
    0 < (num_sums.val : Int) ∧
      ∀ trips : Int, 0 ≤ trips → trips < most.val →
        trips * (num_sums.val : Int) < DeferredSumsLimit := by
  unfold deferred_max_trips_for_sums at hDiv
  rw [deferred_sums_limit_eq] at hDiv
  obtain ⟨numI, hFrom, hRest⟩ := rustm_bind_eq_ok hDiv
  simp only [bind_ok] at hRest
  have hNumVal : numI.val = (num_sums.val : Int) := by
    unfold core.I128.Insts.CoreConvertFromU64.from at hFrom
    have hEq := ok_val_inj hFrom
    rw [← hEq]
    have hU := num_sums.hBounds
    simp only [UScalar.hcast, IScalar.val, UScalar.val, IScalarTy.numBits,
      UScalarTy.numBits, BitVec.toInt_setWidth] at hU ⊢
    exact Int.bmod_eq_of_le (by omega) (by omega)
  have hSpec := i128_checked_div_spec hRest
  simp only [] at hSpec
  have hC : (1073741824#i128 : Std.I128).val = DeferredSumsLimit := by
    unfold DeferredSumsLimit
    decide
  have hPos : 0 < (num_sums.val : Int) := by
    have hGe0 : 0 ≤ (num_sums.val : Int) := Int.natCast_nonneg _
    omega
  refine ⟨hPos, fun trips hT0 hTLt => ?_⟩
  have hMostEq : most.val = DeferredSumsLimit.tdiv (num_sums.val : Int) := by
    rw [hSpec.2, hC, hNumVal]
  have h1 : (trips + 1) * (num_sums.val : Int) ≤ most.val * (num_sums.val : Int) :=
    Int.mul_le_mul_of_nonneg_right (by omega) (by omega)
  have h2 : most.val * (num_sums.val : Int) ≤ DeferredSumsLimit :=
    mul_le_of_le_tdiv_pos hPos (by unfold DeferredSumsLimit; omega) (by rw [← hMostEq])
  have hExpand : (trips + 1) * (num_sums.val : Int) = trips * (num_sums.val : Int) + (num_sums.val : Int) := by
    rw [Int.add_mul, Int.one_mul]
  omega

/-- **Theorem 8 (`deferred_product_bounds_sound`)**:
    Whenever `verify_deferred_product_bounds a b c d = ok true`, every product
    `x * y` with `x ∈ [a, b]` and `y ∈ [c, d]` fits inside `[i64::MIN, i64::MAX]`. -/
theorem deferred_product_bounds_sound (a b c d : Std.I128)
    (hGuard : verify_deferred_product_bounds a b c d = ok true) :
    ∀ x y : Int, a.val ≤ x → x ≤ b.val → c.val ≤ y → y ≤ d.val →
      InI64Range (x * y) := by
  unfold verify_deferred_product_bounds at hGuard
  rw [deferred_product_limit_eq] at hGuard
  simp only [bind_ok] at hGuard
  have hNeg : -. (2147483648#i128 : Std.I128) = ok ((-2147483648)#i128) := rfl
  rw [hNeg] at hGuard
  simp only [bind_ok] at hGuard
  have hB := ok_val_inj hGuard
  have hC1 : (2147483648#i128 : Std.I128).val = 2147483648 := by decide
  have hC2 : ((-2147483648)#i128 : Std.I128).val = -2147483648 := by decide
  simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le,
    IScalar.le_equiv, IScalar.lt_equiv, hC1, hC2] at hB
  intro x y hAX hXB hCY hYD
  have hXAbs : x.natAbs ≤ 2147483648 := by omega
  have hYAbs : y.natAbs ≤ 2147483648 := by omega
  have hProdAbs : (x * y).natAbs ≤ 2147483648 * 2147483648 := by
    rw [Int.natAbs_mul]
    exact Nat.mul_le_mul hXAbs hYAbs
  unfold InI64Range I64Min I64Max
  omega

/-- **Theorem 9 (`version_entry_guard_sound`)**:
    Whenever `verify_version_entry_guard start limit = ok true`, every iteration
    `start ≤ i < limit` satisfies `0 ≤ i < limit`, and both `i + 1` and `i * i`
    fit in `[i64::MIN, i64::MAX]`. -/
theorem version_entry_guard_sound (start limit : Std.I128)
    (hGuard : verify_version_entry_guard start limit = ok true) :
    ∀ i : Int, start.val ≤ i → i < limit.val →
      (0 ≤ i ∧ i < limit.val) ∧ InI64Range (i + 1) ∧ InI64Range (i * i) := by
  have ⟨_, _, h0, h1, _⟩ := loop_const_vals
  unfold verify_version_entry_guard at hGuard
  rw [version_count_limit_eq] at hGuard
  simp only [bind_ok] at hGuard
  have hCast : lift (UScalar.hcast .I128 (2147483648#u64)) = ok (2147483648#i128) := rfl
  rw [hCast] at hGuard
  simp only [bind_ok] at hGuard
  have hB := ok_val_inj hGuard
  have hC : (2147483648#i128 : Std.I128).val = 2147483648 := by decide
  simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le,
    IScalar.le_equiv, h0, h1, hC] at hB
  intro i hStart hEnd
  have hIAbs : i.natAbs ≤ 2147483648 := by omega
  have hSqAbs : (i * i).natAbs ≤ 2147483648 * 2147483648 := by
    rw [Int.natAbs_mul]
    exact Nat.mul_le_mul hIAbs hIAbs
  unfold InI64Range I64Min I64Max
  refine ⟨⟨by omega, hEnd⟩, ⟨by omega, by omega⟩, ⟨by omega, by omega⟩⟩

/-- **Theorem 10 (`interval_add_i64_sound`)**:
    Checked interval addition `[a, b] + [c, d]` is sound over `Int` and guarantees
    the sum fits in `[i64::MIN, i64::MAX]`. -/
theorem interval_add_i64_sound (a b c d lo hi : Std.I128)
    (hAdd : interval_add_i64 a b c d = ok (core.option.Option.Some (lo, hi))) :
    ∀ x y : Int, a.val ≤ x → x ≤ b.val → c.val ≤ y → y ≤ d.val →
      lo.val ≤ x + y ∧ x + y ≤ hi.val ∧ InI64Range (x + y) := by
  unfold interval_add_i64 at hAdd
  obtain ⟨oLo, hLo, hRest1⟩ := rustm_bind_eq_ok hAdd
  obtain ⟨oHi, hHi, hRest2⟩ := rustm_bind_eq_ok hRest1
  cases oLo with
  | none => cases ok_val_inj hRest2
  | some lo' =>
    cases oHi with
    | none => cases ok_val_inj hRest2
    | some hi' =>
      obtain ⟨bFits, hFits, hRest3⟩ := rustm_bind_eq_ok hRest2
      by_cases hCond : (((a <= b) && (c <= d)) && bFits) = true
      · simp only [hCond, ↓reduceIte] at hRest3
        have hEq := ok_val_inj hRest3
        cases hEq
        simp only [Bool.and_eq_true, decide_eq_true_eq, IScalar.le_equiv] at hCond
        rcases hCond with ⟨⟨_, _⟩, rfl⟩
        have hLoEq := i128_checked_add_some hLo
        have hHiEq := i128_checked_add_some hHi
        have hFitsSpec := (fits_i64_range_sound lo hi hFits).2
        intro x y hAX hXB hCY hYD
        refine ⟨by omega, by omega, hFitsSpec (x + y) (by omega) (by omega)⟩
      · simp only [hCond] at hRest3
        cases ok_val_inj hRest3

/-- **Theorem 11 (`interval_sub_i64_sound`)**:
    Checked interval subtraction `[a, b] - [c, d]` is sound over `Int` and guarantees
    the difference fits in `[i64::MIN, i64::MAX]`. -/
theorem interval_sub_i64_sound (a b c d lo hi : Std.I128)
    (hSub : interval_sub_i64 a b c d = ok (core.option.Option.Some (lo, hi))) :
    ∀ x y : Int, a.val ≤ x → x ≤ b.val → c.val ≤ y → y ≤ d.val →
      lo.val ≤ x - y ∧ x - y ≤ hi.val ∧ InI64Range (x - y) := by
  unfold interval_sub_i64 at hSub
  obtain ⟨oLo, hLo, hRest1⟩ := rustm_bind_eq_ok hSub
  obtain ⟨oHi, hHi, hRest2⟩ := rustm_bind_eq_ok hRest1
  cases oLo with
  | none => cases ok_val_inj hRest2
  | some lo' =>
    cases oHi with
    | none => cases ok_val_inj hRest2
    | some hi' =>
      obtain ⟨bFits, hFits, hRest3⟩ := rustm_bind_eq_ok hRest2
      by_cases hCond : (((a <= b) && (c <= d)) && bFits) = true
      · simp only [hCond, ↓reduceIte] at hRest3
        have hEq := ok_val_inj hRest3
        cases hEq
        simp only [Bool.and_eq_true, decide_eq_true_eq, IScalar.le_equiv] at hCond
        rcases hCond with ⟨⟨_, _⟩, rfl⟩
        have hLoEq := i128_checked_sub_some hLo
        have hHiEq := i128_checked_sub_some hHi
        have hFitsSpec := (fits_i64_range_sound lo hi hFits).2
        intro x y hAX hXB hCY hYD
        refine ⟨by omega, by omega, hFitsSpec (x - y) (by omega) (by omega)⟩
      · simp only [hCond] at hRest3
        cases ok_val_inj hRest3

private theorem mul_in_corner_bounds (a b c d x y : Int)
    (hAX : a ≤ x) (hXB : x ≤ b) (hCY : c ≤ y) (hYD : y ≤ d) :
    min (min (a * c) (a * d)) (min (b * c) (b * d)) ≤ x * y ∧
      x * y ≤ max (max (a * c) (a * d)) (max (b * c) (b * d)) := by
  have hAY : min (a * c) (a * d) ≤ a * y ∧ a * y ≤ max (a * c) (a * d) := by
    by_cases hA : 0 ≤ a
    · have h1 := Int.mul_le_mul_of_nonneg_left hCY hA
      have h2 := Int.mul_le_mul_of_nonneg_left hYD hA
      omega
    · have h1 := Int.mul_le_mul_of_nonpos_left (by omega : a ≤ 0) hYD
      have h2 := Int.mul_le_mul_of_nonpos_left (by omega : a ≤ 0) hCY
      omega
  have hBY : min (b * c) (b * d) ≤ b * y ∧ b * y ≤ max (b * c) (b * d) := by
    by_cases hB : 0 ≤ b
    · have h1 := Int.mul_le_mul_of_nonneg_left hCY hB
      have h2 := Int.mul_le_mul_of_nonneg_left hYD hB
      omega
    · have h1 := Int.mul_le_mul_of_nonpos_left (by omega : b ≤ 0) hYD
      have h2 := Int.mul_le_mul_of_nonpos_left (by omega : b ≤ 0) hCY
      omega
  by_cases hY : 0 ≤ y
  · have h1 := Int.mul_le_mul_of_nonneg_right hAX hY
    have h2 := Int.mul_le_mul_of_nonneg_right hXB hY
    omega
  · have h1 := Int.mul_le_mul_of_nonpos_right hXB (by omega : y ≤ 0)
    have h2 := Int.mul_le_mul_of_nonpos_right hAX (by omega : y ≤ 0)
    omega

/-- **Theorem 12 (`interval_mul_i64_sound`)**:
    Checked interval multiplication `[a, b] * [c, d]` is sound over `Int` and
    guarantees every product `x * y` fits in `[i64::MIN, i64::MAX]`. -/
theorem interval_mul_i64_sound (a b c d lo hi : Std.I128)
    (hMul : interval_mul_i64 a b c d = ok (core.option.Option.Some (lo, hi))) :
    ∀ x y : Int, a.val ≤ x → x ≤ b.val → c.val ≤ y → y ≤ d.val →
      lo.val ≤ x * y ∧ x * y ≤ hi.val ∧ InI64Range (x * y) := by
  unfold interval_mul_i64 at hMul
  obtain ⟨o0, h0, hR1⟩ := rustm_bind_eq_ok hMul
  obtain ⟨o1, h1, hR2⟩ := rustm_bind_eq_ok hR1
  obtain ⟨o2, h2, hR3⟩ := rustm_bind_eq_ok hR2
  obtain ⟨o3, h3, hR4⟩ := rustm_bind_eq_ok hR3
  cases o0 with
  | none => cases ok_val_inj hR4
  | some p0 =>
    cases o1 with
    | none => cases ok_val_inj hR4
    | some p1 =>
      cases o2 with
      | none => cases ok_val_inj hR4
      | some p2 =>
        cases o3 with
        | none => cases ok_val_inj hR4
        | some p3 =>
          obtain ⟨m0, hM0, hM0Val⟩ := min_i128_spec p0 p1
          obtain ⟨m1, hM1, hM1Val⟩ := min_i128_spec p2 p3
          obtain ⟨lo', hLo', hLo'Val⟩ := min_i128_spec m0 m1
          obtain ⟨x0, hX0, hX0Val⟩ := max_i128_spec p0 p1
          obtain ⟨x1, hX1, hX1Val⟩ := max_i128_spec p2 p3
          obtain ⟨hi', hHi', hHi'Val⟩ := max_i128_spec x0 x1
          dsimp only [] at hR4
          rw [hM0, bind_ok, hM1, bind_ok, hLo', bind_ok,
              hX0, bind_ok, hX1, bind_ok, hHi', bind_ok] at hR4
          obtain ⟨bFits, hFits, hR5⟩ := rustm_bind_eq_ok hR4
          by_cases hCond : (((a <= b) && (c <= d)) && bFits) = true
          · simp only [hCond, ↓reduceIte] at hR5
            have hEq := ok_val_inj hR5
            cases hEq
            simp only [Bool.and_eq_true, decide_eq_true_eq, IScalar.le_equiv] at hCond
            rcases hCond with ⟨⟨_, _⟩, rfl⟩
            have hp0 := i128_checked_mul_some h0
            have hp1 := i128_checked_mul_some h1
            have hp2 := i128_checked_mul_some h2
            have hp3 := i128_checked_mul_some h3
            have hFitsSpec := (fits_i64_range_sound lo hi hFits).2
            intro x y hAX hXB hCY hYD
            have hCor := mul_in_corner_bounds a.val b.val c.val d.val x y hAX hXB hCY hYD
            have hLoEq : lo.val = min (min (a.val * c.val) (a.val * d.val)) (min (b.val * c.val) (b.val * d.val)) := by
              rw [hLo'Val, hM0Val, hM1Val, hp0, hp1, hp2, hp3]
            have hHiEq : hi.val = max (max (a.val * c.val) (a.val * d.val)) (max (b.val * c.val) (b.val * d.val)) := by
              rw [hHi'Val, hX0Val, hX1Val, hp0, hp1, hp2, hp3]
            refine ⟨by rw [hLoEq]; exact hCor.1, by rw [hHiEq]; exact hCor.2,
              hFitsSpec (x * y) (by rw [hLoEq]; exact hCor.1) (by rw [hHiEq]; exact hCor.2)⟩
          · simp only [hCond] at hR5
            cases ok_val_inj hR5

end BuriKernel.Verification.LoopBounds
