import BuriKernel.Verification.NarrowGuardSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Narrowing & Range-Length Guards

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.narrow_guard.*`), called directly by
`crates/middle/src/compiler/middle/{narrow.rs,lower/lists.rs}`:

1. `elide_inc_overflow_sound`: whenever `can_elide_inc_overflow` returns `true`
   and `x` satisfies the upper bound, `x + 1` stays in `[i64::MIN, i64::MAX]`
   over mathematical `Int`.
2. `elide_dec_overflow_sound`: whenever `can_elide_dec_overflow` returns `true`
   and `x` satisfies the lower bound, `x - 1` stays in `[i64::MIN, i64::MAX]`
   over mathematical `Int`.
3. `u64_lt_i64_len_sound`: whenever `u64_lt_i64_len_fits_i64 idx len = ok true`,
   `0 ≤ len`, `idx` fits in `[0, i64::MAX]`, `idx as i64` is exact, and
   `idx < len` over mathematical `Int`.
4. `checked_range_len_sound`: whenever `checked_range_len start finish inclusive`
   returns `ok (Some n)`, `0 ≤ n ≤ LONGEST_RANGE` and `n` equals the exact
   mathematical count of integers in `[start, finish)` / `[start, finish]`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.narrow_guard
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.NarrowGuard

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem i64_min_val : (core.num.I64.MIN : Std.I64).val = I64_MIN_INT := by
  unfold core.num.I64.MIN I64_MIN_INT
  simp [IScalar.val, I64.rMin]

private theorem i64_max_val : (core.num.I64.MAX : Std.I64).val = I64_MAX_INT := by
  unfold core.num.I64.MAX I64_MAX_INT
  simp [IScalar.val, I64.rMax]

private theorem i64_bounds (x : Std.I64) : I64_MIN_INT ≤ x.val ∧ x.val ≤ I64_MAX_INT := by
  have hLo : -(2 ^ (64 - 1) : Int) ≤ x.bv.toInt := BitVec.le_toInt x.bv
  have hHi : x.bv.toInt < 2 ^ (64 - 1) := BitVec.toInt_lt
  change -(2 ^ 63 : Int) ≤ x.bv.toInt ∧ x.bv.toInt ≤ (2 ^ 63 : Int) - 1
  omega

private theorem longest_range_ok :
    LONGEST_RANGE = ok (140737488355328#i64 : Std.I64) := by
  unfold LONGEST_RANGE
  change IScalar.shiftLeft_IScalar 1#i64 47#i32 = ok (140737488355328#i64 : Std.I64)
  unfold IScalar.shiftLeft_IScalar IScalar.shiftLeft
  have h47Val : (47#i32 : Std.I32).val = 47 := by decide
  have h47Nat : (47#i32 : Std.I32).toNat = 47 := by decide
  simp only [h47Val, h47Nat, IScalarTy.numBits, show (47 : Int) ≥ 0 by omega,
    show (47 : Nat) < 64 by decide, ↓reduceIte]
  rfl

private theorem hcast_i64_to_u64_bv (x : Std.I64) :
    U64.bv (IScalar.hcast .U64 x) = I64.bv x := by
  change x.bv.signExtend 64 = x.bv
  simp

private theorem hcast_u64_to_i64_bv (x : Std.U64) :
    I64.bv (UScalar.hcast .I64 x) = U64.bv x := by
  change BitVec.setWidth 64 x.bv = x.bv
  simp

private theorem i64_val_eq_bv_toInt (x : Std.I64) : x.val = x.bv.toInt := by
  rfl

private theorem u64_val_eq_bv_toNat (x : Std.U64) : x.val = x.bv.toNat := by
  rfl

private theorem hcast_i64_to_u64_nonneg (x : Std.I64) (hNonneg : 0 ≤ x.val) :
    ((IScalar.hcast .U64 x).val : Int) = x.val := by
  rw [u64_val_eq_bv_toNat, hcast_i64_to_u64_bv, i64_val_eq_bv_toInt] at *
  have hLt := x.bv.isLt
  rw [BitVec.toInt_eq_toNat_cond] at hNonneg ⊢
  split at hNonneg
  · rename_i hHalf
    simp [hHalf]
  · rename_i hHalf
    omega

private theorem hcast_u64_to_i64_small (x : Std.U64) (hSmall : x.val ≤ 9223372036854775807) :
    (UScalar.hcast .I64 x).val = (x.val : Int) := by
  rw [i64_val_eq_bv_toInt, hcast_u64_to_i64_bv]
  rw [BitVec.toInt_eq_toNat_cond]
  have hSmallBv : x.bv.toNat ≤ 9223372036854775807 := hSmall
  have hHalf : 2 * x.bv.toNat < 2 ^ 64 := by omega
  simp only [hHalf, ↓reduceIte]
  rfl

private theorem wrapping_sub_u64_val (a b : Std.U64) :
    (U64.wrapping_sub a b).val = (a.bv - b.bv).toNat := by
  rfl

private theorem wrapping_add_u64_val (a b : Std.U64) :
    (U64.wrapping_add a b).val = (a.bv + b.bv).toNat := by
  rfl

private theorem wrapping_sub_u64_i64_diff (start finish : Std.I64) (hLe : start.val ≤ finish.val) :
    (U64.wrapping_sub (IScalar.hcast .U64 finish) (IScalar.hcast .U64 start)).val =
      Int.toNat (finish.val - start.val) := by
  rw [wrapping_sub_u64_val, hcast_i64_to_u64_bv, hcast_i64_to_u64_bv]
  rw [BitVec.toNat_sub]
  simp only [i64_val_eq_bv_toInt, BitVec.toInt_eq_toNat_cond] at hLe ⊢
  have hStartLt := start.bv.isLt
  have hFinishLt := finish.bv.isLt
  by_cases hS : 2 * start.bv.toNat < 2 ^ 64 <;>
    by_cases hF : 2 * finish.bv.toNat < 2 ^ 64 <;>
    simp only [hS, hF, ↓reduceIte] at hLe ⊢ <;>
    omega

/-- **Theorem 1 (`elide_inc_overflow_sound`)**:
    Whenever `can_elide_inc_overflow has_upper_bound upper_bound is_strict`
    returns `ok true` and `x` satisfies the upper bound, `x + 1` lies within
    `[i64::MIN, i64::MAX]` in mathematical `Int`. -/
theorem elide_inc_overflow_sound
    (x upper_bound : Std.I64) (has_upper_bound is_strict : Bool)
    (hElide : can_elide_inc_overflow has_upper_bound upper_bound is_strict = ok true)
    (hBound : SatisfiesUpperBound x.val has_upper_bound upper_bound.val is_strict) :
    I64_MIN_INT ≤ x.val + 1 ∧ x.val + 1 ≤ I64_MAX_INT := by
  unfold can_elide_inc_overflow at hElide
  have hBool := ok_val_inj hElide
  rw [Bool.and_eq_true, Bool.or_eq_true] at hBool
  have hHas : has_upper_bound = true := hBool.1
  have hIn := hBound hHas
  have hx := i64_bounds x
  have hu := i64_bounds upper_bound
  cases is_strict
  · simp only [Bool.false_eq_true, false_or] at hBool
    simp only [Bool.false_eq_true, ↓reduceIte] at hIn
    have hLt : upper_bound < core.num.I64.MAX := of_decide_eq_true hBool.2
    rw [IScalar.lt_equiv, i64_max_val] at hLt
    omega
  · simp only [↓reduceIte] at hIn
    omega

/-- **Theorem 2 (`elide_dec_overflow_sound`)**:
    Whenever `can_elide_dec_overflow has_lower_bound lower_bound is_strict`
    returns `ok true` and `x` satisfies the lower bound, `x - 1` lies within
    `[i64::MIN, i64::MAX]` in mathematical `Int`. -/
theorem elide_dec_overflow_sound
    (x lower_bound : Std.I64) (has_lower_bound is_strict : Bool)
    (hElide : can_elide_dec_overflow has_lower_bound lower_bound is_strict = ok true)
    (hBound : SatisfiesLowerBound x.val has_lower_bound lower_bound.val is_strict) :
    I64_MIN_INT ≤ x.val - 1 ∧ x.val - 1 ≤ I64_MAX_INT := by
  unfold can_elide_dec_overflow at hElide
  have hBool := ok_val_inj hElide
  rw [Bool.and_eq_true, Bool.or_eq_true] at hBool
  have hHas : has_lower_bound = true := hBool.1
  have hIn := hBound hHas
  have hx := i64_bounds x
  have hl := i64_bounds lower_bound
  cases is_strict
  · simp only [Bool.false_eq_true, false_or] at hBool
    simp only [Bool.false_eq_true, ↓reduceIte] at hIn
    have hGt : lower_bound > core.num.I64.MIN := of_decide_eq_true hBool.2
    rw [gt_iff_lt, IScalar.lt_equiv, i64_min_val] at hGt
    omega
  · simp only [↓reduceIte] at hIn
    omega

/-- **Theorem 3 (`u64_lt_i64_len_sound`)**:
    Whenever `u64_lt_i64_len_fits_i64 idx len = ok true`, `len` is non-negative,
    `idx` fits in `[0, i64::MAX]`, `idx as i64` is exact, and `idx < len` in
    mathematical `Int`. -/
theorem u64_lt_i64_len_sound
    (idx : Std.U64) (len : Std.I64)
    (hFit : u64_lt_i64_len_fits_i64 idx len = ok true) :
    0 ≤ len.val ∧
    0 ≤ (idx.val : Int) ∧
    (idx.val : Int) ≤ I64_MAX_INT ∧
    (UScalar.hcast .I64 idx).val = (idx.val : Int) ∧
    (idx.val : Int) < len.val := by
  unfold u64_lt_i64_len_fits_i64 at hFit
  simp only [lift, bind_ok] at hFit
  have hBool := ok_val_inj hFit
  rw [Bool.and_eq_true] at hBool
  have hGe : len ≥ 0#i64 := of_decide_eq_true hBool.1
  have hLt : idx < IScalar.hcast .U64 len := of_decide_eq_true hBool.2
  rw [ge_iff_le, IScalar.le_equiv] at hGe
  have hZero : (0#i64 : Std.I64).val = 0 := by decide
  rw [hZero] at hGe
  rw [UScalar.lt_equiv] at hLt
  have hCastLen := hcast_i64_to_u64_nonneg len hGe
  have hLenBounds := i64_bounds len
  have hIdxLtLen : (idx.val : Int) < len.val := by omega
  have hIdxSmall : idx.val ≤ 9223372036854775807 := by
    unfold I64_MAX_INT at hLenBounds
    omega
  have hExact := hcast_u64_to_i64_small idx hIdxSmall
  refine ⟨hGe, Int.natCast_nonneg idx.val, ?_, hExact, hIdxLtLen⟩
  omega

/-- **Theorem 4 (`checked_range_len_sound`)**:
    Whenever `checked_range_len start finish inclusive = ok (Some n)`,
    `0 ≤ n ≤ LONGEST_RANGE` and `n` equals the exact mathematical count of
    integers in `[start, finish)` (`inclusive = false`) or `[start, finish]`
    (`inclusive = true`). -/
theorem checked_range_len_sound
    (start finish : Std.I64) (inclusive : Bool) (n : Std.I64)
    (hRes : checked_range_len start finish inclusive = ok (core.option.Option.Some n)) :
    0 ≤ n.val ∧
    n.val ≤ LONGEST_RANGE_INT ∧
    n.val = ExactRangeLen start.val finish.val inclusive := by
  unfold checked_range_len at hRes
  unfold core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64 at hRes
  rw [longest_range_ok] at hRes
  simp only [lift, bind_ok] at hRes
  have hMaxVal : (IScalar.hcast .U64 (140737488355328#i64 : Std.I64)).val = 140737488355328 := by
    decide
  have hZeroVal : (0#i64 : Std.I64).val = 0 := by decide
  unfold ExactRangeLen LONGEST_RANGE_INT
  cases inclusive
  · simp only [Bool.false_eq_true, ↓reduceIte] at hRes ⊢
    by_cases hEmpty : start ≥ finish
    · simp only [hEmpty, ↓reduceIte] at hRes
      have hSome := ok_val_inj hRes
      have hn : n = 0#i64 := by cases hSome; rfl
      subst hn
      rw [ge_iff_le, IScalar.le_equiv] at hEmpty
      have hGeInt : start.val ≥ finish.val := hEmpty
      simp [hZeroVal, hGeInt]
    · simp only [hEmpty, ↓reduceIte] at hRes
      rw [ge_iff_le, IScalar.le_equiv] at hEmpty
      have hLtInt : start.val < finish.val := by omega
      have hNotGe : ¬(start.val ≥ finish.val) := by omega
      simp only [hNotGe, ↓reduceIte]
      set diff : Std.U64 :=
        U64.wrapping_sub (IScalar.hcast .U64 finish) (IScalar.hcast .U64 start)
      have hDiffNat : diff.val = Int.toNat (finish.val - start.val) :=
        wrapping_sub_u64_i64_diff start finish (by omega)
      by_cases hFits : diff ≤ IScalar.hcast .U64 (140737488355328#i64 : Std.I64)
      · simp only [hFits, ↓reduceIte] at hRes
        have hSome := ok_val_inj hRes
        have hn : n = UScalar.hcast .I64 diff := by cases hSome; rfl
        subst hn
        rw [UScalar.le_equiv, hMaxVal] at hFits
        have hExact := hcast_u64_to_i64_small diff (by omega)
        omega
      · simp only [hFits, ↓reduceIte] at hRes
        have hEq := ok_val_inj hRes
        cases hEq
  · simp only [↓reduceIte] at hRes ⊢
    by_cases hEmpty : start > finish
    · simp only [hEmpty, ↓reduceIte] at hRes
      have hSome := ok_val_inj hRes
      have hn : n = 0#i64 := by cases hSome; rfl
      subst hn
      rw [gt_iff_lt, IScalar.lt_equiv] at hEmpty
      have hGtInt : start.val > finish.val := hEmpty
      simp [hZeroVal, hGtInt]
    · simp only [hEmpty, ↓reduceIte] at hRes
      rw [gt_iff_lt, IScalar.lt_equiv] at hEmpty
      have hLeInt : start.val ≤ finish.val := by omega
      have hNotGt : ¬(start.val > finish.val) := by omega
      simp only [hNotGt, ↓reduceIte]
      set diff : Std.U64 :=
        U64.wrapping_sub (IScalar.hcast .U64 finish) (IScalar.hcast .U64 start)
      have hDiffNat : diff.val = Int.toNat (finish.val - start.val) :=
        wrapping_sub_u64_i64_diff start finish hLeInt
      by_cases hFits : diff < IScalar.hcast .U64 (140737488355328#i64 : Std.I64)
      · simp only [hFits, ↓reduceIte] at hRes
        unfold core.num.U64.wrapping_add rust_primitives.arithmetic.wrapping_add_u64 at hRes
        simp only [bind_ok] at hRes
        have hSome := ok_val_inj hRes
        set plus1 : Std.U64 := U64.wrapping_add diff 1#u64
        have hn : n = UScalar.hcast .I64 plus1 := by cases hSome; rfl
        subst hn
        rw [UScalar.lt_equiv, hMaxVal] at hFits
        have hPlus1Val : plus1.val = diff.val + 1 := by
          rw [wrapping_add_u64_val, BitVec.toNat_add]
          have hOne : (1#u64 : Std.U64).bv.toNat = 1 := by decide
          rw [hOne]
          have hDiffBv : diff.bv.toNat = diff.val := rfl
          omega
        have hExact := hcast_u64_to_i64_small plus1 (by omega)
        omega
      · simp only [hFits, ↓reduceIte] at hRes
        have hEq := ok_val_inj hRes
        cases hEq

end BuriKernel.Verification.NarrowGuard
