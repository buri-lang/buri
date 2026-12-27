import BuriKernel.Verification.PureRyuSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Shared Pure Ryū Arithmetic Kernel

Every theorem below verifies the **actual production Rust code** in
`cli/runtime/pure_ryu.rs` extracted via Hax/Aeneas (`buri_kernel.pure_ryu.*`):

1. `ryu_inv_table_in_bounds`: for every `e2 ∈ [0, 970]` (covering every finite
   `f64` with `e2 ≥ 0`), `ryu_inv_index e2` succeeds with value equal to
   `ryuInvIndexSpec e2.val.toNat` and strictly `< 291 = POW5_INV_TABLE_LEN`.
2. `ryu_fwd_table_in_bounds`: for every `e2 ∈ [-1076, -1]` (covering every
   finite `f64` with `e2 < 0`, including `[-1074, -1]`), `ryu_fwd_index e2`
   succeeds with value equal to `ryuFwdIndexSpec (-e2.val).toNat` and strictly
   `< 326 = POW5_FWD_TABLE_LEN`.
3. `ieee_f64_e2_in_table_bounds`: for every finite IEEE-754 `f64` biased
   exponent `ieeeExp ∈ [0, 2046]`, `ieee_e2 ieeeExp` produces `e2 ∈ [-1076, 969]`,
   guaranteeing that both Ryū table lookups are always in bounds.
4. `ryu_table_lookup_in_bounds`: whenever `idx < table.len()`, `ryu_table_lookup`
   returns the exact table entry `table[idx]` with zero `unsafe`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.pure_ryu

namespace BuriKernel.Verification.PureRyu

private theorem u32_ushr_18 (word : Std.U32) :
    (word >>> 18#i32) = ok (UScalar.mk (ty := .U32) (word.bv >>> 18)) := by
  change UScalar.shiftRight_IScalar word 18#i32 = _
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have h18Val : (18#i32 : Std.I32).val = 18 := by decide
  have h18Nat : (18#i32 : Std.I32).toNat = 18 := by decide
  simp only [h18Val, h18Nat, UScalarTy.numBits, show (18 : Int) ≥ 0 by omega,
    show (18 : Nat) < 32 by decide, ↓reduceIte]
  rfl

private theorem u32_ushr_20 (word : Std.U32) :
    (word >>> 20#i32) = ok (UScalar.mk (ty := .U32) (word.bv >>> 20)) := by
  change UScalar.shiftRight_IScalar word 20#i32 = _
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have h20Val : (20#i32 : Std.I32).val = 20 := by decide
  have h20Nat : (20#i32 : Std.I32).toNat = 20 := by decide
  simp only [h20Val, h20Nat, UScalarTy.numBits, show (20 : Int) ≥ 0 by omega,
    show (20 : Nat) < 32 by decide, ↓reduceIte]
  rfl

private theorem i32_hcast_u32_val (x : Std.I32) (hNonNeg : 0 ≤ x.val) :
    (IScalar.hcast .U32 x).val = x.val.toNat := by
  change (x.bv.signExtend 32).toNat = x.val.toNat
  simp only [BitVec.signExtend_eq_setWidth_of_le x.bv (by omega : 32 ≤ 32), BitVec.setWidth_eq]
  have hVal : x.val = x.bv.toInt := rfl
  rw [hVal, BitVec.toInt_eq_toNat_cond] at hNonNeg ⊢
  split at hNonNeg <;> omega

private theorem u32_cast_usize_val (x : Std.U32) (hSmall : x.val < 1000) :
    (UScalar.cast .Usize x).val = x.val := by
  have _ := hSmall
  unfold UScalar.cast UScalar.val
  have hXVal : x.bv.toNat = x.val := rfl
  rw [BitVec.toNat_setWidth]
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp only [UScalarTy.numBits, hBits] <;> omega

private theorem i32_hcast_usize_val (x : Std.I32) (hNonNeg : 0 ≤ x.val) (hSmall : x.val < 1000) :
    (IScalar.hcast .Usize x).val = x.val.toNat := by
  unfold IScalar.hcast UScalar.val
  have hBvToNat : x.bv.toNat = x.val.toNat := by
    have hVal : x.val = x.bv.toInt := rfl
    rw [hVal, BitVec.toInt_eq_toNat_cond] at hNonNeg hSmall ⊢
    split at hNonNeg <;> omega
  have hMsb : x.bv.msb = false := by
    rw [BitVec.msb_eq_decide]
    exact decide_eq_false (by omega)
  rw [BitVec.signExtend_eq_setWidth_of_msb_false hMsb, BitVec.toNat_setWidth, hBvToNat]
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp only [UScalarTy.numBits, hBits] <;> omega

private theorem u32_wrapping_mul_val (a b : Std.U32) (hNoOverflow : a.val * b.val < 2 ^ 32) :
    ∃ r, core.num.U32.wrapping_mul a b = ok r ∧ r.val = a.val * b.val := by
  unfold core.num.U32.wrapping_mul rust_primitives.arithmetic.wrapping_mul_u32
  refine ⟨_, rfl, ?_⟩
  change (a.bv * b.bv).toNat = a.bv.toNat * b.bv.toNat
  rw [BitVec.toNat_mul]
  exact Nat.mod_eq_of_lt hNoOverflow

private theorem u32_wrapping_sub_val (a b : Std.U32) (hGe : b.val ≤ a.val) :
    ∃ r, core.num.U32.wrapping_sub a b = ok r ∧ r.val = a.val - b.val := by
  unfold core.num.U32.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u32
  refine ⟨_, rfl, ?_⟩
  change (a.bv - b.bv).toNat = a.bv.toNat - b.bv.toNat
  rw [BitVec.toNat_sub_of_le]
  exact hGe

private theorem i32_wrapping_sub_val (a b : Std.I32)
    (hRange : -(2 ^ 31 : Int) ≤ a.val - b.val ∧ a.val - b.val < 2 ^ 31) :
    ∃ r, core.num.I32.wrapping_sub a b = ok r ∧ r.val = a.val - b.val := by
  unfold core.num.I32.wrapping_sub rust_primitives.arithmetic.wrapping_sub_i32
  refine ⟨_, rfl, ?_⟩
  have hA : a.bv.toInt = a.val := rfl
  have hB : b.bv.toInt = b.val := rfl
  change (a.bv - b.bv).toInt = a.val - b.val
  rw [BitVec.toInt_sub, hA, hB]
  exact Int.bmod_eq_of_le (by omega) (by omega)

private theorem i32_wrapping_neg_val (x : Std.I32) (hRange : -2000 ≤ x.val ∧ x.val ≤ 2000) :
    ∃ r, core.num.I32.wrapping_neg x = ok r ∧ r.val = -x.val := by
  unfold core.num.I32.wrapping_neg
  have h0 : (0#i32 : Std.I32).val = 0 := by decide
  obtain ⟨r, hSub, hVal⟩ := i32_wrapping_sub_val 0#i32 x (by rw [h0]; omega)
  unfold core.num.I32.wrapping_sub at hSub
  exact ⟨r, hSub, by rw [hVal, h0]; omega⟩

private theorem u32_hcast_i32_val (x : Std.U32) (hSmall : x.val < 2 ^ 31) :
    (UScalar.hcast .I32 x).val = (x.val : Int) := by
  have hX : x.bv.toNat = x.val := rfl
  change (BitVec.setWidth 32 x.bv).toInt = (x.val : Int)
  rw [BitVec.setWidth_eq, BitVec.toInt_eq_toNat_of_lt (by omega), hX]

/-- **Ryū Inverse Table Bounds Theorem**: For every `e2 ∈ [0, 970]` (which
    covers every finite IEEE-754 `f64` with `e2 ≥ 0`), Hax-extracted
    `pure_ryu.ryu_inv_index e2` succeeds with index equal to
    `ryuInvIndexSpec e2.val.toNat` and strictly less than `POW5_INV_TABLE_LEN`
    (`291`). -/
theorem ryu_inv_table_in_bounds (e2 : Std.I32) (hLo : 0 ≤ e2.val) (hHi : e2.val ≤ 970) :
    ∃ idx, ryu_inv_index e2 = ok idx ∧
      idx.val = ryuInvIndexSpec e2.val.toNat ∧
      idx.val < POW5_INV_TABLE_LEN.val := by
  unfold ryu_inv_index log10_pow2
  have hCast : (IScalar.hcast .U32 e2).val = e2.val.toNat := i32_hcast_u32_val e2 hLo
  have h78913 : (78913#u32 : Std.U32).val = 78913 := by decide
  have hMulBound : (IScalar.hcast .U32 e2).val * (78913#u32 : Std.U32).val < 2 ^ 32 := by
    rw [hCast, h78913]; omega
  obtain ⟨prod, hMul, hProdVal⟩ := u32_wrapping_mul_val (IScalar.hcast .U32 e2) 78913#u32 hMulBound
  rw [hCast, h78913] at hProdVal
  have hShiftVal : (UScalar.mk (ty := .U32) (prod.bv >>> 18)).val = (e2.val.toNat * 78913) / 262144 := by
    change (prod.bv >>> 18).toNat = _
    rw [BitVec.toNat_ushiftRight]
    have : prod.bv.toNat = e2.val.toNat * 78913 := hProdVal
    rw [this, Nat.shiftRight_eq_div_pow]
  have hInvLen : POW5_INV_TABLE_LEN.val = 291 := by
    unfold POW5_INV_TABLE_LEN
    decide
  by_cases hGt3 : e2 > 3#i32
  · have hE2Gt3 : e2.val > 3 := by
      have h3 : (3#i32 : Std.I32).val = 3 := by decide
      have : e2.val > (3#i32 : Std.I32).val := hGt3
      omega
    have h1Val : (1#u32 : Std.U32).val = 1 := by decide
    have hGe1 : (1#u32 : Std.U32).val ≤ (UScalar.mk (ty := .U32) (prod.bv >>> 18)).val := by
      rw [hShiftVal, h1Val]; omega
    obtain ⟨q, hSub, hQVal⟩ := u32_wrapping_sub_val (UScalar.mk (ty := .U32) (prod.bv >>> 18)) 1#u32 hGe1
    rw [hShiftVal, h1Val] at hQVal
    simp only [hGt3, ↓reduceIte, lift, bind_ok, hMul, u32_ushr_18, hSub]
    refine ⟨UScalar.cast .Usize q, rfl, ?_, ?_⟩
    · rw [u32_cast_usize_val q (by omega)]
      unfold ryuInvIndexSpec
      have hNatGt3 : e2.val.toNat > 3 := by omega
      simp [hNatGt3, hQVal]
    · rw [u32_cast_usize_val q (by omega), hInvLen]
      omega
  · have hE2Le3 : e2.val ≤ 3 := by
      have h3 : (3#i32 : Std.I32).val = 3 := by decide
      have : ¬ (e2.val > (3#i32 : Std.I32).val) := hGt3
      omega
    have h0Val : (0#u32 : Std.U32).val = 0 := by decide
    obtain ⟨q, hSub, hQVal⟩ := u32_wrapping_sub_val (UScalar.mk (ty := .U32) (prod.bv >>> 18)) 0#u32 (by rw [h0Val]; omega)
    rw [hShiftVal, h0Val] at hQVal
    simp only [hGt3, ↓reduceIte, lift, bind_ok, hMul, u32_ushr_18, hSub]
    refine ⟨UScalar.cast .Usize q, rfl, ?_, ?_⟩
    · rw [u32_cast_usize_val q (by omega)]
      unfold ryuInvIndexSpec
      have hNatLe3 : ¬ (e2.val.toNat > 3) := by omega
      simp [hNatLe3, hQVal]
    · rw [u32_cast_usize_val q (by omega), hInvLen]
      omega

/-- **Ryū Forward Table Bounds Theorem**: For every `e2 ∈ [-1076, -1]` (which
    covers every finite IEEE-754 `f64` with `e2 < 0`, including `[-1074, -1]`),
    Hax-extracted `pure_ryu.ryu_fwd_index e2` succeeds with index equal to
    `ryuFwdIndexSpec (-e2.val).toNat` and strictly less than
    `POW5_FWD_TABLE_LEN` (`326`). -/
theorem ryu_fwd_table_in_bounds (e2 : Std.I32) (hLo : -1076 ≤ e2.val) (hHi : e2.val ≤ -1) :
    ∃ idx, ryu_fwd_index e2 = ok idx ∧
      idx.val = ryuFwdIndexSpec (-e2.val).toNat ∧
      idx.val < POW5_FWD_TABLE_LEN.val := by
  unfold ryu_fwd_index log10_pow5
  obtain ⟨negE2, hNeg, hNegVal⟩ := i32_wrapping_neg_val e2 (by omega)
  have hNegPos : 1 ≤ negE2.val ∧ negE2.val ≤ 1076 := by omega
  have hCast : (IScalar.hcast .U32 negE2).val = negE2.val.toNat := i32_hcast_u32_val negE2 (by omega)
  have h732923 : (732923#u32 : Std.U32).val = 732923 := by decide
  have hMulBound : (IScalar.hcast .U32 negE2).val * (732923#u32 : Std.U32).val < 2 ^ 32 := by
    rw [hCast, h732923]; omega
  obtain ⟨prod, hMul, hProdVal⟩ := u32_wrapping_mul_val (IScalar.hcast .U32 negE2) 732923#u32 hMulBound
  rw [hCast, h732923] at hProdVal
  have hShiftVal : (UScalar.mk (ty := .U32) (prod.bv >>> 20)).val = (negE2.val.toNat * 732923) / 1048576 := by
    change (prod.bv >>> 20).toNat = _
    rw [BitVec.toNat_ushiftRight]
    have : prod.bv.toNat = negE2.val.toNat * 732923 := hProdVal
    rw [this, Nat.shiftRight_eq_div_pow]
  have hFwdLen : POW5_FWD_TABLE_LEN.val = 326 := by
    unfold POW5_FWD_TABLE_LEN
    decide
  have hNegNatEq : negE2.val.toNat = (-e2.val).toNat := by omega
  by_cases hGt1 : negE2 > 1#i32
  · have hNegGt1 : negE2.val > 1 := by
      have h1 : (1#i32 : Std.I32).val = 1 := by decide
      have : negE2.val > (1#i32 : Std.I32).val := hGt1
      omega
    have h1Val : (1#u32 : Std.U32).val = 1 := by decide
    have hGe1 : (1#u32 : Std.U32).val ≤ (UScalar.mk (ty := .U32) (prod.bv >>> 20)).val := by
      rw [hShiftVal, h1Val]; omega
    obtain ⟨qU32, hSubU32, hQU32Val⟩ :=
      u32_wrapping_sub_val (UScalar.mk (ty := .U32) (prod.bv >>> 20)) 1#u32 hGe1
    rw [hShiftVal, h1Val] at hQU32Val
    have hQI32Val : (UScalar.hcast .I32 qU32).val = (qU32.val : Int) :=
      u32_hcast_i32_val qU32 (by omega)
    obtain ⟨iI32, hSubI32, hII32Val⟩ :=
      i32_wrapping_sub_val negE2 (UScalar.hcast .I32 qU32) (by rw [hQI32Val]; omega)
    rw [hQI32Val] at hII32Val
    simp only [hNeg, bind_ok, hGt1, ↓reduceIte, lift, hMul, u32_ushr_20, hSubU32, hSubI32]
    refine ⟨IScalar.hcast .Usize iI32, rfl, ?_, ?_⟩
    · rw [i32_hcast_usize_val iI32 (by omega) (by omega)]
      unfold ryuFwdIndexSpec
      have hNatGt1 : (-e2.val).toNat > 1 := by omega
      simp only [hNatGt1, ↓reduceIte]
      omega
    · rw [i32_hcast_usize_val iI32 (by omega) (by omega), hFwdLen]
      omega
  · have hNegEq1 : negE2.val = 1 := by
      have h1 : (1#i32 : Std.I32).val = 1 := by decide
      have : ¬ (negE2.val > (1#i32 : Std.I32).val) := hGt1
      omega
    have h0Val : (0#u32 : Std.U32).val = 0 := by decide
    obtain ⟨qU32, hSubU32, hQU32Val⟩ :=
      u32_wrapping_sub_val (UScalar.mk (ty := .U32) (prod.bv >>> 20)) 0#u32 (by rw [h0Val]; omega)
    rw [hShiftVal, h0Val] at hQU32Val
    have hQI32Val : (UScalar.hcast .I32 qU32).val = (qU32.val : Int) :=
      u32_hcast_i32_val qU32 (by omega)
    obtain ⟨iI32, hSubI32, hII32Val⟩ :=
      i32_wrapping_sub_val negE2 (UScalar.hcast .I32 qU32) (by rw [hQI32Val]; omega)
    rw [hQI32Val] at hII32Val
    simp only [hNeg, bind_ok, hGt1, ↓reduceIte, lift, hMul, u32_ushr_20, hSubU32, hSubI32]
    refine ⟨IScalar.hcast .Usize iI32, rfl, ?_, ?_⟩
    · rw [i32_hcast_usize_val iI32 (by omega) (by omega)]
      unfold ryuFwdIndexSpec
      have hNatEq1 : (-e2.val).toNat = 1 := by omega
      simp [hNatEq1]
      omega
    · rw [i32_hcast_usize_val iI32 (by omega) (by omega), hFwdLen]
      omega

/-- **Finite `f64` Biased Exponent Range Theorem**: For every finite IEEE-754
    `f64` biased exponent `ieeeExp ∈ [0, 2046]`, `pure_ryu.ieee_e2 ieeeExp`
    produces `e2 ∈ [-1076, 969]`, guaranteeing that both `ryu_inv_index` and
    `ryu_fwd_index` stay strictly within their power-of-5 table bounds. -/
theorem ieee_f64_e2_in_table_bounds (ieeeExp : Std.I32)
    (hLo : 0 ≤ ieeeExp.val) (hHi : ieeeExp.val ≤ 2046) :
    ∃ e2, ieee_e2 ieeeExp = ok e2 ∧ -1076 ≤ e2.val ∧ e2.val ≤ 969 := by
  unfold ieee_e2
  have h1077 : (1077#i32 : Std.I32).val = 1077 := by decide
  by_cases hZero : ieeeExp = 0#i32
  · have h1 : (1#i32 : Std.I32).val = 1 := by decide
    obtain ⟨e2, hSub, hE2Val⟩ := i32_wrapping_sub_val 1#i32 1077#i32 (by rw [h1, h1077]; omega)
    simp only [hZero, ↓reduceIte, bind_ok, hSub]
    exact ⟨e2, rfl, by rw [hE2Val, h1, h1077]; omega, by rw [hE2Val, h1, h1077]; omega⟩
  · have hPos : 1 ≤ ieeeExp.val := by
      have hNe : ieeeExp.val ≠ 0 := by
        intro hEq
        apply hZero
        apply IScalar.eq_of_val_eq
        simpa using hEq
      omega
    obtain ⟨e2, hSub, hE2Val⟩ := i32_wrapping_sub_val ieeeExp 1077#i32 (by rw [h1077]; omega)
    simp only [hZero, ↓reduceIte, bind_ok, hSub]
    exact ⟨e2, rfl, by rw [hE2Val, h1077]; omega, by rw [hE2Val, h1077]; omega⟩

/-- **Safe Ryū Table Lookup Theorem**: Whenever `idx < table.len()`,
    `pure_ryu.ryu_table_lookup table idx` returns the exact entry
    `table[idx]` without any `unsafe` indexing. -/
theorem ryu_table_lookup_in_bounds
    (table : Slice (Array Std.U64 2#usize)) (idx : Std.Usize)
    (hIn : idx.val < table.val.length) :
    ryu_table_lookup table idx = ok (table.val[idx.val]'hIn) := by
  unfold ryu_table_lookup
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hLt : idx < Slice.len table := by simpa [Slice.len] using hIn
  have hGetElem : table[idx]? = some (table.val[idx.val]'hIn) := by
    change table.val[idx.val]? = some (table.val[idx.val]'hIn)
    exact List.getElem?_eq_getElem hIn
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]

end BuriKernel.Verification.PureRyu
