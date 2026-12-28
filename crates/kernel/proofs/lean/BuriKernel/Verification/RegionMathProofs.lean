import BuriKernel.Verification.RegionMathSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Stencil Region Math Kernel

Every theorem below proves exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.region_math.*`), called directly by
`crates/stencil/src/compiler/backend/stencil/region.rs`:

1. `pool_zero_raw_handles_disjoint`: for any raw offset `< 2^40`, raw, pool,
   and zero handles are pairwise disjoint and uniquely classified by
   `is_pool_handle` and `is_zero_handle`.
2. `handle_encode_decode_roundtrip`: for any raw offset `< 2^40`, encoding
   as a pool or zero handle (or leaving raw) and calling
   `decode_handle_offset` recovers the exact raw offset; for `raw ≥ 2^40`,
   both encoders return `None`.
3. `align_up_pow2_sound`: whenever `align_up_pow2 offset align = ok (Some
   aligned)`, `align` is a non-zero power of two, `offset ≤ aligned`,
   `aligned % align = 0`, and `aligned < offset + align`.
4. `rebase_offset_in_bounds`: whenever `rebase_offset offset base total_len =
   ok (Some rebased)`, `rebased = base + offset` with no overflow and
   `rebased ≤ total_len`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM

namespace BuriKernel.Verification.RegionMath

private theorem uscalar_eq_of_bv_eq {ty : UScalarTy} {a b : UScalar ty}
    (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

/-! ## Constant Evaluation Lemmas -/

private theorem pool_tag_eq :
    buri_kernel.region_math.POOL_TAG = ok ⟨1#64 <<< 40⟩ := by
  unfold buri_kernel.region_math.POOL_TAG
  change UScalar.shiftLeft_IScalar 1#u64 40#i32 = ok ⟨1#64 <<< 40⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  simp [BitVec.shiftLeft_eq]

private theorem zero_tag_eq :
    buri_kernel.region_math.ZERO_TAG = ok ⟨1#64 <<< 41⟩ := by
  unfold buri_kernel.region_math.ZERO_TAG
  change UScalar.shiftLeft_IScalar 1#u64 41#i32 = ok ⟨1#64 <<< 41⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  simp [BitVec.shiftLeft_eq]

private theorem raw_offset_limit_eq :
    buri_kernel.region_math.RAW_OFFSET_LIMIT = ok ⟨1#64 <<< 40⟩ := by
  unfold buri_kernel.region_math.RAW_OFFSET_LIMIT
  change UScalar.shiftLeft_IScalar 1#u64 40#i32 = ok ⟨1#64 <<< 40⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  simp [BitVec.shiftLeft_eq]

private theorem usize_max_val :
    core.num.Usize.MAX.bv.toNat = 2 ^ System.Platform.numBits - 1 := by
  change Usize.max = 2 ^ System.Platform.numBits - 1
  simp only [Usize.max, Usize.numBits, UScalarTy.numBits]

/-! ## Bit-Vector Lemmas for Tagged Handles -/

private theorem bv64_tagged_handle_properties (raw : BitVec 64)
    (hLt : raw < (1#64 <<< 40)) :
    (raw &&& (1#64 <<< 40)) = 0#64 ∧
    (raw &&& (1#64 <<< 41)) = 0#64 ∧
    (((1#64 <<< 40) ||| raw) &&& (1#64 <<< 40)) ≠ 0#64 ∧
    (((1#64 <<< 40) ||| raw) &&& (1#64 <<< 41)) = 0#64 ∧
    (((1#64 <<< 41) ||| raw) &&& (1#64 <<< 40)) = 0#64 ∧
    (((1#64 <<< 41) ||| raw) &&& (1#64 <<< 41)) ≠ 0#64 ∧
    raw ≠ ((1#64 <<< 40) ||| raw) ∧
    raw ≠ ((1#64 <<< 41) ||| raw) ∧
    ((1#64 <<< 40) ||| raw) ≠ ((1#64 <<< 41) ||| raw) ∧
    (((1#64 <<< 40) ||| raw) &&& ~~~((1#64 <<< 40) ||| (1#64 <<< 41))) = raw ∧
    (((1#64 <<< 41) ||| raw) &&& ~~~((1#64 <<< 40) ||| (1#64 <<< 41))) = raw ∧
    (raw &&& ~~~((1#64 <<< 40) ||| (1#64 <<< 41))) = raw := by
  bv_decide

/-! ## Generic Bit-Vector Lemmas for `usize` Power-of-Two Alignment -/

private theorem bv_pow2_of_and_sub_one_eq_zero {w : Nat} (a : BitVec w)
    (hNeZero : a ≠ 0#w) (hPow2 : (a &&& (a - 1#w)) = 0#w) :
    ∃ k : Nat, k < w ∧ a.toNat = 2 ^ k := by
  have hPos : 0 < a.toNat := by
    by_contra h
    apply hNeZero
    apply BitVec.eq_of_toNat_eq
    have h0 : (0#w : BitVec w).toNat = 0 := by simp
    omega
  let k := Nat.log2 a.toNat
  have hGe : 2 ^ k ≤ a.toNat := Nat.log2_self_le (by omega)
  have hLt : a.toNat < 2 ^ (k + 1) := Nat.lt_log2_self
  have hKLt : k < w := by
    have hA : a.toNat < 2 ^ w := a.isLt
    by_contra hKGe
    have hW : 2 ^ w ≤ 2 ^ k := Nat.pow_le_pow_right (by omega) (by omega)
    omega
  refine ⟨k, hKLt, ?_⟩
  by_contra hNe
  have hGt : 2 ^ k < a.toNat := by omega
  have h1Val : (1#w : BitVec w).toNat = 1 := by
    rw [BitVec.toNat_ofNat]
    have h1Lt : 1 < 2 ^ w := by
      have : 2 ^ 1 ≤ 2 ^ w := Nat.pow_le_pow_right (by omega) (by omega)
      omega
    exact Nat.mod_eq_of_lt h1Lt
  have hSubNat : (a - 1#w).toNat = a.toNat - 1 := by
    rw [BitVec.toNat_sub_of_le]
    · rw [h1Val]
    · change (1#w : BitVec w).toNat ≤ a.toNat; rw [h1Val]; omega
  have hBitA : a.getLsbD k = true := by
    rw [BitVec.getLsbD_eq_getElem hKLt, BitVec.getElem_eq_testBit_toNat,
      Nat.testBit_eq_decide_div_mod_eq]
    have hDiv : a.toNat / 2 ^ k = 1 := by
      have h1 : 1 * 2 ^ k ≤ a.toNat := by omega
      have h2 : a.toNat < 2 * 2 ^ k := by rw [Nat.pow_succ] at hLt; omega
      exact Nat.div_eq_of_lt_le h1 h2
    simp [hDiv]
  have hBitSub : (a - 1#w).getLsbD k = true := by
    rw [BitVec.getLsbD_eq_getElem hKLt, BitVec.getElem_eq_testBit_toNat,
      Nat.testBit_eq_decide_div_mod_eq, hSubNat]
    have hDiv : (a.toNat - 1) / 2 ^ k = 1 := by
      have h1 : 1 * 2 ^ k ≤ a.toNat - 1 := by omega
      have h2 : a.toNat - 1 < 2 * 2 ^ k := by rw [Nat.pow_succ] at hLt; omega
      exact Nat.div_eq_of_lt_le h1 h2
    simp [hDiv]
  have hAndBit : (a &&& (a - 1#w)).getLsbD k = true := by
    simp [BitVec.getLsbD_and, hBitA, hBitSub]
  rw [hPow2] at hAndBit
  simp at hAndBit

private theorem bv_and_not_pow2_eq {w : Nat} (x : BitVec w) (k : Nat) (hK : k < w) :
    (x &&& ~~~(BitVec.ofNat w (2 ^ k - 1))).toNat = x.toNat - x.toNat % 2 ^ k := by
  have hPowPos : 0 < 2 ^ k := Nat.pow_pos (by omega)
  have hPowLe : 2 ^ k ≤ 2 ^ w := Nat.pow_le_pow_right (by omega) (by omega)
  have hTarget : BitVec.ofNat w (x.toNat - x.toNat % 2 ^ k) =
      (x &&& ~~~(BitVec.ofNat w (2 ^ k - 1))) := by
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_not, BitVec.getLsbD_ofNat, hi, decide_true,
      Bool.true_and]
    have hDivMod : 2 ^ k * (x.toNat / 2 ^ k) = x.toNat - x.toNat % 2 ^ k := by
      have := Nat.div_add_mod x.toNat (2 ^ k); omega
    rw [← hDivMod, Nat.testBit_two_pow_sub_one]
    by_cases hILt : i < k
    · simp only [hILt, decide_true, Bool.not_true, Bool.and_false]
      rw [Nat.testBit_eq_decide_div_mod_eq]
      have hPowSplit : 2 ^ k = 2 ^ i * 2 ^ (k - i) := by
        rw [← Nat.pow_add, Nat.add_sub_cancel' (by omega)]
      have hEven : 2 ∣ 2 ^ (k - i) := by
        have : 2 ^ (k - i) = 2 * 2 ^ (k - i - 1) := by
          rw [← Nat.pow_succ']; congr 1; omega
        exact ⟨2 ^ (k - i - 1), this⟩
      have hDiv : (2 ^ k * (x.toNat / 2 ^ k)) / 2 ^ i = 2 ^ (k - i) * (x.toNat / 2 ^ k) := by
        rw [hPowSplit, Nat.mul_assoc, Nat.mul_div_cancel_left _ (Nat.pow_pos (by omega))]
      rw [hDiv]
      rcases hEven with ⟨m, hm⟩
      rw [hm, Nat.mul_assoc, Nat.mul_mod_right]
      rfl
    · simp only [hILt, decide_false, Bool.not_false, Bool.and_true]
      rw [BitVec.getLsbD_eq_getElem hi, BitVec.getElem_eq_testBit_toNat]
      simp only [Nat.testBit_eq_decide_div_mod_eq]
      have hPowSplit : 2 ^ i = 2 ^ k * 2 ^ (i - k) := by
        rw [← Nat.pow_add, Nat.add_sub_cancel' (by omega)]
      rw [hPowSplit, Nat.mul_div_mul_left _ _ hPowPos, ← Nat.div_div_eq_div_mul]
  rw [← hTarget, BitVec.toNat_ofNat]
  have hLt : x.toNat - x.toNat % 2 ^ k < 2 ^ w := by
    have := x.isLt; omega
  exact Nat.mod_eq_of_lt hLt

private theorem bv_align_up_properties {w : Nat}
    (valueBits alignBits : BitVec w)
    (isNonZero : alignBits ≠ 0#w)
    (isPow2 : (alignBits &&& (alignBits - 1#w)) = 0#w)
    (noOverflow : valueBits.toNat + (alignBits - 1#w).toNat < 2 ^ w) :
    let alignedBits := (valueBits + (alignBits - 1#w)) &&& ~~~(alignBits - 1#w)
    valueBits.toNat ≤ alignedBits.toNat ∧
    alignedBits.toNat % alignBits.toNat = 0 ∧
    alignedBits.toNat < valueBits.toNat + alignBits.toNat := by
  intro alignedBits
  obtain ⟨k, hKLt, hAlignPow⟩ := bv_pow2_of_and_sub_one_eq_zero alignBits isNonZero isPow2
  have alignPos : 0 < alignBits.toNat := by
    rw [hAlignPow]; exact Nat.pow_pos (by omega)
  have h1Val : (1#w : BitVec w).toNat = 1 := by
    rw [BitVec.toNat_ofNat]
    have h1Lt : 1 < 2 ^ w := by
      have : 2 ^ 1 ≤ 2 ^ w := Nat.pow_le_pow_right (by omega) (by omega)
      omega
    exact Nat.mod_eq_of_lt h1Lt
  have maskVal : (alignBits - 1#w).toNat = alignBits.toNat - 1 := by
    rw [BitVec.toNat_sub_of_le]
    · rw [h1Val]
    · change (1#w : BitVec w).toNat ≤ alignBits.toNat; rw [h1Val]; omega
  have hMaskEq : alignBits - 1#w = BitVec.ofNat w (2 ^ k - 1) := by
    apply BitVec.eq_of_toNat_eq
    rw [maskVal, hAlignPow, BitVec.toNat_ofNat]
    have hLt : 2 ^ k - 1 < 2 ^ w := by
      have : 2 ^ k ≤ 2 ^ w := Nat.pow_le_pow_right (by omega) (by omega)
      omega
    exact (Nat.mod_eq_of_lt hLt).symm
  let sumBv : BitVec w := valueBits + (alignBits - 1#w)
  have sumToNat : sumBv.toNat = valueBits.toNat + (alignBits - 1#w).toNat := by
    rw [BitVec.toNat_add, Nat.mod_eq_of_lt noOverflow]
  have hAlignedEq : alignedBits.toNat = sumBv.toNat - sumBv.toNat % 2 ^ k := by
    change (sumBv &&& ~~~(alignBits - 1#w)).toNat = sumBv.toNat - sumBv.toNat % 2 ^ k
    rw [hMaskEq]
    exact bv_and_not_pow2_eq sumBv k hKLt
  have hRemLt : sumBv.toNat % 2 ^ k < 2 ^ k := Nat.mod_lt _ (Nat.pow_pos (by omega))
  have hDivMod : 2 ^ k * (sumBv.toNat / 2 ^ k) + sumBv.toNat % 2 ^ k = sumBv.toNat :=
    Nat.div_add_mod sumBv.toNat (2 ^ k)
  have hAlignedMul : alignedBits.toNat = 2 ^ k * (sumBv.toNat / 2 ^ k) := by omega
  refine ⟨by omega, ?_, by omega⟩
  rw [hAlignPow, hAlignedMul, Nat.mul_mod_right]

/-! ## Headline Theorems -/

/-- **Headline RegionMath Theorem 1**: For every raw offset `< 2^40`, raw,
    pool, and zero handles are pairwise disjoint and uniquely distinguished by
    `is_pool_handle` and `is_zero_handle`. -/
theorem pool_zero_raw_handles_disjoint (raw : Std.U64) (hValid : RawOffsetValid raw) :
    ∃ p z : Std.U64,
      buri_kernel.region_math.encode_pool_handle raw = ok (core.option.Option.Some p) ∧
      buri_kernel.region_math.encode_zero_handle raw = ok (core.option.Option.Some z) ∧
      buri_kernel.region_math.is_pool_handle raw = ok false ∧
      buri_kernel.region_math.is_zero_handle raw = ok false ∧
      buri_kernel.region_math.is_pool_handle p = ok true ∧
      buri_kernel.region_math.is_zero_handle p = ok false ∧
      buri_kernel.region_math.is_pool_handle z = ok false ∧
      buri_kernel.region_math.is_zero_handle z = ok true ∧
      raw ≠ p ∧ raw ≠ z ∧ p ≠ z := by
  have hLimVal : ((⟨1#64 <<< 40⟩ : Std.U64)).val = 2 ^ 40 := by decide
  have hRawLtLim : raw < (⟨1#64 <<< 40⟩ : Std.U64) := by
    change raw.val < ((⟨1#64 <<< 40⟩ : Std.U64)).val
    rw [hLimVal]; exact hValid
  have hRawBvLt : raw.bv < (1#64 <<< 40) := by
    change raw.bv.toNat < (1#64 <<< 40).toNat
    exact hRawLtLim
  have hProps := bv64_tagged_handle_properties raw.bv hRawBvLt
  let p : Std.U64 := ⟨(1#64 <<< 40) ||| raw.bv⟩
  let z : Std.U64 := ⟨(1#64 <<< 41) ||| raw.bv⟩
  refine ⟨p, z, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · unfold buri_kernel.region_math.encode_pool_handle
    rw [raw_offset_limit_eq, bind_ok, ite_eq_left_iff.mpr (fun h => absurd hRawLtLim h),
      pool_tag_eq, bind_ok]
    simp only [lift, bind_ok]
    rfl
  · unfold buri_kernel.region_math.encode_zero_handle
    rw [raw_offset_limit_eq, bind_ok, ite_eq_left_iff.mpr (fun h => absurd hRawLtLim h),
      zero_tag_eq, bind_ok]
    simp only [lift, bind_ok]
    rfl
  · unfold buri_kernel.region_math.is_pool_handle
    rw [pool_tag_eq, bind_ok]
    simp only [lift, bind_ok, ok.injEq, bne_eq_false_iff_eq]
    exact uscalar_eq_of_bv_eq hProps.1
  · unfold buri_kernel.region_math.is_zero_handle
    rw [zero_tag_eq, bind_ok]
    simp only [lift, bind_ok, ok.injEq, bne_eq_false_iff_eq]
    exact uscalar_eq_of_bv_eq hProps.2.1
  · unfold buri_kernel.region_math.is_pool_handle
    rw [pool_tag_eq, bind_ok]
    simp only [lift, bind_ok, ok.injEq, bne_iff_ne, ne_eq]
    intro hEq
    exact hProps.2.2.1 (congrArg UScalar.bv hEq)
  · unfold buri_kernel.region_math.is_zero_handle
    rw [zero_tag_eq, bind_ok]
    simp only [lift, bind_ok, ok.injEq, bne_eq_false_iff_eq]
    exact uscalar_eq_of_bv_eq hProps.2.2.2.1
  · unfold buri_kernel.region_math.is_pool_handle
    rw [pool_tag_eq, bind_ok]
    simp only [lift, bind_ok, ok.injEq, bne_eq_false_iff_eq]
    exact uscalar_eq_of_bv_eq hProps.2.2.2.2.1
  · unfold buri_kernel.region_math.is_zero_handle
    rw [zero_tag_eq, bind_ok]
    simp only [lift, bind_ok, ok.injEq, bne_iff_ne, ne_eq]
    intro hEq
    exact hProps.2.2.2.2.2.1 (congrArg UScalar.bv hEq)
  · intro hEq; exact hProps.2.2.2.2.2.2.1 (congrArg UScalar.bv hEq)
  · intro hEq; exact hProps.2.2.2.2.2.2.2.1 (congrArg UScalar.bv hEq)
  · intro hEq; exact hProps.2.2.2.2.2.2.2.2.1 (congrArg UScalar.bv hEq)

/-- **Headline RegionMath Theorem 2**: For every raw offset `< 2^40`, encoding
    into a pool or zero handle (or leaving raw) and calling
    `decode_handle_offset` recovers `raw` identically; for `raw ≥ 2^40`, both
    encoders return `None`. -/
theorem handle_encode_decode_roundtrip (raw : Std.U64) :
    (RawOffsetValid raw →
      ∃ p z : Std.U64,
        buri_kernel.region_math.encode_pool_handle raw = ok (core.option.Option.Some p) ∧
        buri_kernel.region_math.encode_zero_handle raw = ok (core.option.Option.Some z) ∧
        buri_kernel.region_math.decode_handle_offset p = ok raw ∧
        buri_kernel.region_math.decode_handle_offset z = ok raw ∧
        buri_kernel.region_math.decode_handle_offset raw = ok raw) ∧
    (¬ RawOffsetValid raw →
      buri_kernel.region_math.encode_pool_handle raw = ok core.option.Option.None ∧
      buri_kernel.region_math.encode_zero_handle raw = ok core.option.Option.None) := by
  have hLimVal : ((⟨1#64 <<< 40⟩ : Std.U64)).val = 2 ^ 40 := by decide
  constructor
  · intro hValid
    have hRawLtLim : raw < (⟨1#64 <<< 40⟩ : Std.U64) := by
      change raw.val < ((⟨1#64 <<< 40⟩ : Std.U64)).val
      rw [hLimVal]; exact hValid
    have hRawBvLt : raw.bv < (1#64 <<< 40) := by
      change raw.bv.toNat < (1#64 <<< 40).toNat
      exact hRawLtLim
    have hProps := bv64_tagged_handle_properties raw.bv hRawBvLt
    let p : Std.U64 := ⟨(1#64 <<< 40) ||| raw.bv⟩
    let z : Std.U64 := ⟨(1#64 <<< 41) ||| raw.bv⟩
    refine ⟨p, z, ?_, ?_, ?_, ?_, ?_⟩
    · unfold buri_kernel.region_math.encode_pool_handle
      rw [raw_offset_limit_eq, bind_ok, ite_eq_left_iff.mpr (fun h => absurd hRawLtLim h),
        pool_tag_eq, bind_ok]
      simp only [lift, bind_ok]
      rfl
    · unfold buri_kernel.region_math.encode_zero_handle
      rw [raw_offset_limit_eq, bind_ok, ite_eq_left_iff.mpr (fun h => absurd hRawLtLim h),
        zero_tag_eq, bind_ok]
      simp only [lift, bind_ok]
      rfl
    · unfold buri_kernel.region_math.decode_handle_offset
      rw [pool_tag_eq, bind_ok, zero_tag_eq, bind_ok]
      simp only [lift, bind_ok, ok.injEq]
      exact uscalar_eq_of_bv_eq hProps.2.2.2.2.2.2.2.2.2.1
    · unfold buri_kernel.region_math.decode_handle_offset
      rw [pool_tag_eq, bind_ok, zero_tag_eq, bind_ok]
      simp only [lift, bind_ok, ok.injEq]
      exact uscalar_eq_of_bv_eq hProps.2.2.2.2.2.2.2.2.2.2.1
    · unfold buri_kernel.region_math.decode_handle_offset
      rw [pool_tag_eq, bind_ok, zero_tag_eq, bind_ok]
      simp only [lift, bind_ok, ok.injEq]
      exact uscalar_eq_of_bv_eq hProps.2.2.2.2.2.2.2.2.2.2.2
  · intro hNotValid
    have hNotLt : ¬ (raw < (⟨1#64 <<< 40⟩ : Std.U64)) := by
      intro hLt
      apply hNotValid
      change raw.val < ((⟨1#64 <<< 40⟩ : Std.U64)).val at hLt
      rw [hLimVal] at hLt
      exact hLt
    constructor
    · unfold buri_kernel.region_math.encode_pool_handle
      rw [raw_offset_limit_eq, bind_ok, ite_eq_right_iff.mpr (fun h => absurd h hNotLt)]
    · unfold buri_kernel.region_math.encode_zero_handle
      rw [raw_offset_limit_eq, bind_ok, ite_eq_right_iff.mpr (fun h => absurd h hNotLt)]

/-- **Headline RegionMath Theorem 3**: `region_math.align_up_pow2` guarantees
    that every returned aligned `usize` offset is `≥ offset`, a multiple of
    `align`, strictly below `offset + align`, and only succeeds for non-zero
    power-of-two `align` without `usize` overflow. -/
theorem align_up_pow2_sound (offset align aligned : Std.Usize)
    (hOk : buri_kernel.region_math.align_up_pow2 offset align =
      ok (core.option.Option.Some aligned)) :
    AlignUpPow2Spec offset align aligned := by
  unfold buri_kernel.region_math.align_up_pow2 at hOk
  have hWrapMask : core.num.Usize.wrapping_sub align 1#usize =
      ok (⟨align.bv - 1#System.Platform.numBits⟩ : Std.Usize) := by
    apply congrArg ok
    apply uscalar_eq_of_bv_eq
    let oneBv : BitVec System.Platform.numBits := (1#usize : Std.Usize).bv
    change align.bv - oneBv = align.bv - 1#System.Platform.numBits
    congr 1
    apply BitVec.eq_of_toNat_eq
    have h1 : oneBv.toNat = 1 := by
      change (1#usize : Std.Usize).val = 1
      decide
    have h1' : (1#System.Platform.numBits).toNat = 1 := by
      rw [BitVec.toNat_ofNat]
      have hPos : 1 < 2 ^ System.Platform.numBits := by
        have hGe := System.Platform.numBits_eq
        rcases hGe with h | h <;> simp [h]
      exact Nat.mod_eq_of_lt hPos
    exact h1.trans h1'.symm
  rw [hWrapMask] at hOk
  simp only [bind_ok, lift] at hOk
  let mask : Std.Usize := ⟨align.bv - 1#System.Platform.numBits⟩
  by_cases hZero : align = 0#usize
  · simp [hZero] at hOk
  · by_cases hPow : (align &&& mask) != 0#usize
    · simp [mask, hZero, hPow] at hOk
    · simp only [mask, hZero, hPow, decide_false, Bool.false_or, Bool.false_eq_true,
        ↓reduceIte] at hOk
      have hWrapMax : core.num.Usize.wrapping_sub core.num.Usize.MAX mask =
          ok ⟨core.num.Usize.MAX.bv - mask.bv⟩ := rfl
      rw [hWrapMax] at hOk
      simp only [bind_ok] at hOk
      let maxVal : Std.Usize := ⟨core.num.Usize.MAX.bv - mask.bv⟩
      split at hOk
      · simp at hOk
      · rename_i hGt
        have hWrapAdd : core.num.Usize.wrapping_add offset mask =
            ok ⟨offset.bv + (align.bv - 1#System.Platform.numBits)⟩ := rfl
        rw [hWrapAdd] at hOk
        simp only [bind_ok, ok.injEq] at hOk
        injection hOk with hOk
        have hAlignNeZeroBv : align.bv ≠ 0#System.Platform.numBits := by
          intro h
          apply hZero
          cases align; simp at h; subst h; rfl
        have hPow2Bv : (align.bv &&& (align.bv - 1#System.Platform.numBits)) =
            0#System.Platform.numBits := by
          have hEq : (align &&& mask) = 0#usize := by
            simp only [bne_iff_ne, ne_eq, not_not] at hPow
            exact hPow
          exact congrArg UScalar.bv hEq
        have hMaxBvVal : core.num.Usize.MAX.bv.toNat = 2 ^ System.Platform.numBits - 1 :=
          usize_max_val
        have hMaxSubVal : maxVal.val =
            (2 ^ System.Platform.numBits - 1) - (align.bv - 1#System.Platform.numBits).toNat := by
          change (core.num.Usize.MAX.bv - mask.bv).toNat = _
          rw [BitVec.toNat_sub_of_le]
          · rw [hMaxBvVal]
          · have hLt := mask.bv.isLt
            change mask.bv.toNat ≤ core.num.Usize.MAX.bv.toNat
            rw [hMaxBvVal]; omega
        have hNoOverflowNat :
            offset.bv.toNat + (align.bv - 1#System.Platform.numBits).toNat <
              2 ^ System.Platform.numBits := by
          have hPos : 0 < 2 ^ System.Platform.numBits := Nat.pow_pos (by omega)
          have hMaskLt : (align.bv - 1#System.Platform.numBits).toNat < 2 ^ System.Platform.numBits :=
            mask.bv.isLt
          change ¬ (maxVal.val < offset.val) at hGt
          change offset.val + (align.bv - 1#System.Platform.numBits).toNat <
            2 ^ System.Platform.numBits
          omega
        have hProps := bv_align_up_properties offset.bv align.bv hAlignNeZeroBv hPow2Bv hNoOverflowNat
        have hAlignedBv : aligned.bv =
            (offset.bv + (align.bv - 1#System.Platform.numBits)) &&&
              ~~~(align.bv - 1#System.Platform.numBits) := by
          rw [← hOk]; rfl
        have hAlignPos : 0 < align.val := by
          by_contra hLe
          apply hAlignNeZeroBv
          apply BitVec.eq_of_toNat_eq
          have h0 : (0#System.Platform.numBits).toNat = 0 := by simp
          change align.bv.toNat = 0
          change ¬ (0 < align.bv.toNat) at hLe
          omega
        refine ⟨hAlignPos, hPow2Bv, ?_, ?_, ?_⟩
        · change offset.bv.toNat ≤ aligned.bv.toNat
          rw [hAlignedBv]; exact hProps.1
        · change aligned.bv.toNat % align.bv.toNat = 0
          rw [hAlignedBv]; exact hProps.2.1
        · change aligned.bv.toNat < offset.bv.toNat + align.bv.toNat
          rw [hAlignedBv]; exact hProps.2.2

/-- **Headline RegionMath Theorem 4**: `region_math.rebase_offset` guarantees
    that whenever it returns `Some rebased`, `rebased = base + offset` with no
    `usize` overflow and `rebased ≤ total_len`. -/
theorem rebase_offset_in_bounds (offset base total_len rebased : Std.Usize)
    (hOk : buri_kernel.region_math.rebase_offset offset base total_len =
      ok (core.option.Option.Some rebased)) :
    RebaseOffsetSpec offset base total_len rebased := by
  unfold buri_kernel.region_math.rebase_offset at hOk
  have hWrapMax : core.num.Usize.wrapping_sub core.num.Usize.MAX base =
      ok ⟨core.num.Usize.MAX.bv - base.bv⟩ := rfl
  rw [hWrapMax] at hOk
  simp only [bind_ok] at hOk
  let rem : Std.Usize := ⟨core.num.Usize.MAX.bv - base.bv⟩
  split at hOk
  · simp at hOk
  · rename_i hNotGt
    have hWrapAdd : core.num.Usize.wrapping_add base offset =
        ok ⟨base.bv + offset.bv⟩ := rfl
    rw [hWrapAdd] at hOk
    simp only [bind_ok] at hOk
    split at hOk
    · rename_i hLeTotal
      simp only [ok.injEq] at hOk
      injection hOk with hEq
      have hMaxBvVal : core.num.Usize.MAX.bv.toNat = 2 ^ System.Platform.numBits - 1 :=
        usize_max_val
      have hRemVal : rem.val = (2 ^ System.Platform.numBits - 1) - base.val := by
        change (core.num.Usize.MAX.bv - base.bv).toNat = _
        rw [BitVec.toNat_sub_of_le]
        · rw [hMaxBvVal]; rfl
        · have hLt := base.bv.isLt
          change base.bv.toNat ≤ core.num.Usize.MAX.bv.toNat
          rw [hMaxBvVal]; omega
      have hNoOverflow : base.bv.toNat + offset.bv.toNat < 2 ^ System.Platform.numBits := by
        have hBaseLt : base.val < 2 ^ System.Platform.numBits := base.bv.isLt
        change ¬ (rem.val < offset.val) at hNotGt
        change base.val + offset.val < 2 ^ System.Platform.numBits
        omega
      have hAddVal : (⟨base.bv + offset.bv⟩ : Std.Usize).val = base.val + offset.val := by
        change (base.bv + offset.bv).toNat = base.bv.toNat + offset.bv.toNat
        rw [BitVec.toNat_add, Nat.mod_eq_of_lt hNoOverflow]
      subst hEq
      exact ⟨hAddVal, hLeTotal⟩
    · simp at hOk

end BuriKernel.Verification.RegionMath
