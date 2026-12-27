import BuriKernel.Verification.Elf64Spec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's ELF64 Linker Math Kernel

Every theorem below proves exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.elf64.*`), called by
`cli/src/build/direct_elf.rs`:

1. `fits_signed_sound`: `elf64.fits_signed` never panics for any `(v, bits)`
   (including `bits = 0`, `bits = 64`, `bits ≥ 65`), returns `false` for
   `bits = 0`, `true` for `bits ≥ 64`, and exact two's-complement range
   `-2^(bits - 1) ≤ v < 2^(bits - 1)` for `1 ≤ bits < 64`.
2. `fits_unsigned_sound`: `elf64.fits_unsigned` never panics and decides
   exact unsigned `bits`-bit fit.
3. `align_up_sound`: whenever `elf64.align_up value align = ok (Some aligned)`,
   `align` is a non-zero power of two, `value ≤ aligned`, `aligned % align = 0`,
   and `aligned < value + align`.
4. `patch_adr_imm21_sound`: `elf64.patch_adr_imm21` succeeds iff
   `-2^20 ≤ imm21 < 2^20`, preserves all non-immediate bits, and encodes the
   exact signed 21-bit immediate in `immlo`/`immhi`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM

namespace BuriKernel.Verification.Elf64

/-! ## Helper Bit-Vector & Scalar Lemmas -/

private theorem bv64_pow2_of_and_sub_one_eq_zero (a : BitVec 64)
    (hNeZero : a ≠ 0#64) (hPow2 : (a &&& (a - 1#64)) = 0#64) :
    ∃ k : Nat, k < 64 ∧ a.toNat = 2 ^ k := by
  have hPos : 0 < a.toNat := by
    by_contra h
    apply hNeZero
    apply BitVec.eq_of_toNat_eq
    have h0 : (0#64 : BitVec 64).toNat = 0 := rfl
    omega
  let k := Nat.log2 a.toNat
  have hGe : 2 ^ k ≤ a.toNat := Nat.log2_self_le (by omega)
  have hLt : a.toNat < 2 ^ (k + 1) := Nat.lt_log2_self
  have hKLt64 : k < 64 := by
    have hA : a.toNat < 2 ^ 64 := a.isLt
    by_contra hKGe
    have h64 : 2 ^ 64 ≤ 2 ^ k := Nat.pow_le_pow_right (by omega) (by omega)
    omega
  refine ⟨k, hKLt64, ?_⟩
  by_contra hNe
  have hGt : 2 ^ k < a.toNat := by omega
  have hSubNat : (a - 1#64).toNat = a.toNat - 1 := by
    rw [BitVec.toNat_sub_of_le]
    · rfl
    · change 1 ≤ a.toNat; omega
  have hBitA : a.getLsbD k = true := by
    rw [BitVec.getLsbD_eq_getElem hKLt64, BitVec.getElem_eq_testBit_toNat,
      Nat.testBit_eq_decide_div_mod_eq]
    have hDiv : a.toNat / 2 ^ k = 1 := by
      have h1 : 1 * 2 ^ k ≤ a.toNat := by omega
      have h2 : a.toNat < 2 * 2 ^ k := by rw [Nat.pow_succ] at hLt; omega
      exact Nat.div_eq_of_lt_le h1 h2
    simp [hDiv]
  have hBitSub : (a - 1#64).getLsbD k = true := by
    rw [BitVec.getLsbD_eq_getElem hKLt64, BitVec.getElem_eq_testBit_toNat,
      Nat.testBit_eq_decide_div_mod_eq, hSubNat]
    have hDiv : (a.toNat - 1) / 2 ^ k = 1 := by
      have h1 : 1 * 2 ^ k ≤ a.toNat - 1 := by omega
      have h2 : a.toNat - 1 < 2 * 2 ^ k := by rw [Nat.pow_succ] at hLt; omega
      exact Nat.div_eq_of_lt_le h1 h2
    simp [hDiv]
  have hAndBit : (a &&& (a - 1#64)).getLsbD k = true := by
    simp [BitVec.getLsbD_and, hBitA, hBitSub]
  rw [hPow2] at hAndBit
  simp at hAndBit

private theorem bv64_and_not_pow2_eq (x : BitVec 64) (k : Nat) (hK : k < 64) :
    (x &&& ~~~(BitVec.ofNat 64 (2 ^ k - 1))).toNat = x.toNat - x.toNat % 2 ^ k := by
  have hPowPos : 0 < 2 ^ k := Nat.pow_pos (by omega)
  have hPowLe : 2 ^ k ≤ 2 ^ 64 := Nat.pow_le_pow_right (by omega) (by omega)
  have hMaskNat : (BitVec.ofNat 64 (2 ^ k - 1)).toNat = 2 ^ k - 1 := by
    rw [BitVec.toNat_ofNat]
    exact Nat.mod_eq_of_lt (by omega)
  have hTarget : BitVec.ofNat 64 (x.toNat - x.toNat % 2 ^ k) =
      (x &&& ~~~(BitVec.ofNat 64 (2 ^ k - 1))) := by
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
      have hSubPos : 1 ≤ k - i := by omega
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
  have hLt : x.toNat - x.toNat % 2 ^ k < 2 ^ 64 := by
    have := x.isLt; omega
  exact Nat.mod_eq_of_lt hLt

private theorem bv64_align_up_properties
    (valueBits alignBits : BitVec 64)
    (isNonZero : alignBits ≠ 0#64)
    (isPow2 : (alignBits &&& (alignBits - 1#64)) = 0#64)
    (noOverflow : valueBits.toNat + (alignBits - 1#64).toNat < 2 ^ 64) :
    let alignedBits := (valueBits + (alignBits - 1#64)) &&& ~~~(alignBits - 1#64)
    valueBits.toNat ≤ alignedBits.toNat ∧
    alignedBits.toNat % alignBits.toNat = 0 ∧
    alignedBits.toNat < valueBits.toNat + alignBits.toNat := by
  intro alignedBits
  obtain ⟨k, hKLt, hAlignPow⟩ := bv64_pow2_of_and_sub_one_eq_zero alignBits isNonZero isPow2
  have alignPos : 0 < alignBits.toNat := by
    rw [hAlignPow]; exact Nat.pow_pos (by omega)
  have maskVal : (alignBits - 1#64).toNat = alignBits.toNat - 1 := by
    rw [BitVec.toNat_sub_of_le]
    · rfl
    · change 1 ≤ alignBits.toNat; omega
  have hMaskEq : alignBits - 1#64 = BitVec.ofNat 64 (2 ^ k - 1) := by
    apply BitVec.eq_of_toNat_eq
    rw [maskVal, hAlignPow, BitVec.toNat_ofNat]
    have hLt : 2 ^ k - 1 < 2 ^ 64 := by
      have : 2 ^ k ≤ 2 ^ 64 := Nat.pow_le_pow_right (by omega) (by omega)
      omega
    exact (Nat.mod_eq_of_lt hLt).symm
  let sumBv : BitVec 64 := valueBits + (alignBits - 1#64)
  have sumToNat : sumBv.toNat = valueBits.toNat + (alignBits - 1#64).toNat := by
    rw [BitVec.toNat_add, Nat.mod_eq_of_lt noOverflow]
  have hAlignedEq : alignedBits.toNat = sumBv.toNat - sumBv.toNat % 2 ^ k := by
    change (sumBv &&& ~~~(alignBits - 1#64)).toNat = sumBv.toNat - sumBv.toNat % 2 ^ k
    rw [hMaskEq]
    exact bv64_and_not_pow2_eq sumBv k hKLt
  have hRemLt : sumBv.toNat % 2 ^ k < 2 ^ k := Nat.mod_lt _ (Nat.pow_pos (by omega))
  have hDivMod : 2 ^ k * (sumBv.toNat / 2 ^ k) + sumBv.toNat % 2 ^ k = sumBv.toNat :=
    Nat.div_add_mod sumBv.toNat (2 ^ k)
  have hAlignedMul : alignedBits.toNat = 2 ^ k * (sumBv.toNat / 2 ^ k) := by omega
  refine ⟨by omega, ?_, by omega⟩
  rw [hAlignPow, hAlignedMul, Nat.mul_mod_right]

theorem bv64_sshiftRight_top_iff (v : BitVec 64) (shift : Nat) (_hShift : shift < 63) :
    (v.sshiftRight shift = 0#64 ∨ v.sshiftRight shift = (-1#64)) ↔
    (-(2 ^ shift : Int) ≤ v.toInt ∧ v.toInt < (2 ^ shift : Int)) := by
  have hToInt : (v.sshiftRight shift).toInt = v.toInt / (2 ^ shift : Int) := by
    rw [BitVec.toInt_sshiftRight]
    exact Int.shiftRight_eq_div_pow v.toInt shift
  have hPowPos : (0 : Int) < (2 ^ shift : Int) := by positivity
  constructor
  · intro hTop
    rcases hTop with hZero | hNegOne
    · have hDiv : v.toInt / (2 ^ shift : Int) = 0 := by
        rw [← hToInt, hZero]; rfl
      have hModNonneg : 0 ≤ v.toInt % (2 ^ shift : Int) := Int.emod_nonneg _ (by omega)
      have hModLt : v.toInt % (2 ^ shift : Int) < (2 ^ shift : Int) := Int.emod_lt_of_pos _ hPowPos
      have hEq := Int.emod_add_mul_ediv v.toInt (2 ^ shift : Int)
      rw [hDiv] at hEq
      omega
    · have hDiv : v.toInt / (2 ^ shift : Int) = -1 := by
        rw [← hToInt, hNegOne]; rfl
      have hModNonneg : 0 ≤ v.toInt % (2 ^ shift : Int) := Int.emod_nonneg _ (by omega)
      have hModLt : v.toInt % (2 ^ shift : Int) < (2 ^ shift : Int) := Int.emod_lt_of_pos _ hPowPos
      have hEq := Int.emod_add_mul_ediv v.toInt (2 ^ shift : Int)
      rw [hDiv] at hEq
      omega
  · intro ⟨hLo, hHi⟩
    by_cases hNonNeg : 0 ≤ v.toInt
    · left
      apply BitVec.eq_of_toInt_eq
      rw [hToInt]
      have hDiv : v.toInt / (2 ^ shift : Int) = 0 := Int.ediv_eq_zero_of_lt hNonNeg hHi
      simpa using hDiv
    · right
      apply BitVec.eq_of_toInt_eq
      rw [hToInt]
      have hDiv : v.toInt / (2 ^ shift : Int) = -1 := by
        have h1 : v.toInt + (2 ^ shift : Int) < (2 ^ shift : Int) := by omega
        have h2 : 0 ≤ v.toInt + (2 ^ shift : Int) := by omega
        have hAdd := Int.add_ediv_of_dvd_right (a := v.toInt) (b := (2 ^ shift : Int))
          (c := (2 ^ shift : Int)) (dvd_refl _)
        have hSelf : (2 ^ shift : Int) / (2 ^ shift : Int) = 1 := Int.ediv_self (by omega)
        have hZero : (v.toInt + (2 ^ shift : Int)) / (2 ^ shift : Int) = 0 :=
          Int.ediv_eq_zero_of_lt h2 h1
        omega
      simpa using hDiv

private theorem bv64_ushiftRight_zero_iff (v : BitVec 64) (bits : Nat) :
    (v >>> bits = 0#64) ↔ v.toNat < 2 ^ bits := by
  have hToNat : (v >>> bits).toNat = v.toNat / 2 ^ bits := by
    rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]
  have hPowPos : 0 < 2 ^ bits := Nat.pow_pos (by omega)
  constructor
  · intro hZero
    have hDiv : v.toNat / 2 ^ bits = 0 := by
      rw [← hToNat, hZero]; rfl
    have hLt := Nat.div_eq_zero_iff.mp hDiv
    omega
  · intro hLt
    apply BitVec.eq_of_toNat_eq
    rw [hToNat]
    exact Nat.div_eq_of_lt hLt

private theorem i64_shr_u32_ok (v : Std.I64) (shift : Std.U32) (hLt : shift.val < 64) :
    (v >>> shift) = ok ⟨v.bv.sshiftRight shift.val⟩ := by
  change IScalar.shiftRight_UScalar v shift = ok ⟨v.bv.sshiftRight shift.val⟩
  unfold IScalar.shiftRight_UScalar IScalar.shiftRight
  simp [hLt, BitVec.sshiftRight_eq]

private theorem u64_shr_u32_ok (v : Std.U64) (shift : Std.U32) (hLt : shift.val < 64) :
    (v >>> shift) = ok ⟨v.bv >>> shift.val⟩ := by
  change UScalar.shiftRight_UScalar v shift = ok ⟨v.bv >>> shift.val⟩
  unfold UScalar.shiftRight_UScalar UScalar.shiftRight
  simp [hLt, BitVec.ushiftRight_eq]

/-! ## Headline Theorems -/

/-- **Headline ELF64 Theorem 1**: `elf64.fits_signed` is total (never panics
    for any `bits`, including `0`, `64`, `65`, `u32::MAX`) and returns `true`
    if and only if `v` fits in a signed `bits`-bit two's-complement field. -/
theorem fits_signed_sound (v : Std.I64) (bits : Std.U32) :
    ∃ res : Bool,
      buri_kernel.elf64.fits_signed v bits = ok res ∧
      (res = true ↔ SignedFitsInBits v bits) := by
  unfold buri_kernel.elf64.fits_signed SignedFitsInBits
  by_cases hZero : bits = 0#u32
  · subst hZero
    exact ⟨false, by simp, by simp⟩
  · have hValNeZero : bits.val ≠ 0 := by
      intro h
      apply hZero
      cases bits
      simp only [UScalar.val] at h
      congr
      exact BitVec.eq_of_toNat_eq h
    by_cases hGe64 : bits ≥ 64#u32
    · have hValGe64 : bits.val ≥ 64 := hGe64
      exact ⟨true, by simp [hZero, hGe64], by simp [hValNeZero, hValGe64]⟩
    · have hValLt64 : bits.val < 64 := by
        change ¬ (64 ≤ bits.val) at hGe64
        omega
      have hWrapSub : core.num.U32.wrapping_sub bits 1#u32 = ok ⟨bits.bv - 1#32⟩ := rfl
      have hShiftVal : (⟨bits.bv - 1#32⟩ : Std.U32).val = bits.val - 1 := by
        change (bits.bv - 1#32).toNat = bits.bv.toNat - 1
        rw [BitVec.toNat_sub_of_le]
        · rfl
        · change 1 ≤ bits.val; omega
      have hShiftLt64 : (⟨bits.bv - 1#32⟩ : Std.U32).val < 64 := by omega
      have hShr := i64_shr_u32_ok v ⟨bits.bv - 1#32⟩ hShiftLt64
      let top : Std.I64 := ⟨v.bv.sshiftRight (bits.val - 1)⟩
      have hTopEq : (⟨v.bv.sshiftRight (⟨bits.bv - 1#32⟩ : Std.U32).val⟩ : Std.I64) = top := by
        simp [top, hShiftVal]
      refine ⟨decide (top = 0#i64) || decide (top = (-1)#i64), ?_, ?_⟩
      · simp only [hZero, ↓reduceIte, hGe64, hWrapSub, bind_ok, hShr, hTopEq]
      · have hNotGe64 : ¬ (bits.val ≥ 64) := by omega
        simp only [hValNeZero, ↓reduceIte, hNotGe64, Bool.or_eq_true, decide_eq_true_eq]
        have hIff := bv64_sshiftRight_top_iff v.bv (bits.val - 1) (by omega)
        have hTop0 : (top = 0#i64) ↔ (v.bv.sshiftRight (bits.val - 1) = 0#64) := by
          constructor
          · intro h; exact congrArg IScalar.bv h
          · intro h; exact congrArg (IScalar.mk (ty := .I64)) h
        have hTopNeg1 : (top = (-1)#i64) ↔ (v.bv.sshiftRight (bits.val - 1) = (-1#64)) := by
          constructor
          · intro h; exact congrArg IScalar.bv h
          · intro h; exact congrArg (IScalar.mk (ty := .I64)) h
        rw [hTop0, hTopNeg1, hIff]
        rfl

/-- **Headline ELF64 Theorem 2**: `elf64.fits_unsigned` is total and decides
    exact unsigned `bits`-bit fit. -/
theorem fits_unsigned_sound (v : Std.U64) (bits : Std.U32) :
    ∃ res : Bool,
      buri_kernel.elf64.fits_unsigned v bits = ok res ∧
      (res = true ↔ UnsignedFitsInBits v bits) := by
  unfold buri_kernel.elf64.fits_unsigned UnsignedFitsInBits
  by_cases hZero : bits = 0#u32
  · subst hZero
    exact ⟨false, by simp, by simp⟩
  · have hValNeZero : bits.val ≠ 0 := by
      intro h
      apply hZero
      cases bits
      simp only [UScalar.val] at h
      congr
      exact BitVec.eq_of_toNat_eq h
    by_cases hGe64 : bits ≥ 64#u32
    · have hValGe64 : bits.val ≥ 64 := hGe64
      exact ⟨true, by simp [hZero, hGe64], by simp [hValNeZero, hValGe64]⟩
    · have hValLt64 : bits.val < 64 := by
        change ¬ (64 ≤ bits.val) at hGe64
        omega
      have hShr := u64_shr_u32_ok v bits hValLt64
      refine ⟨decide ((⟨v.bv >>> bits.val⟩ : Std.U64) = 0#u64), ?_, ?_⟩
      · simp [hZero, hGe64, hShr, bind_ok]
      · have hNotGe64 : ¬ (bits.val ≥ 64) := by omega
        simp only [hValNeZero, ↓reduceIte, hNotGe64, decide_eq_true_eq]
        have hEq0 : ((⟨v.bv >>> bits.val⟩ : Std.U64) = 0#u64) ↔ (v.bv >>> bits.val = 0#64) := by
          constructor
          · intro h; exact congrArg UScalar.bv h
          · intro h; exact congrArg (UScalar.mk (ty := .U64)) h
        rw [hEq0, bv64_ushiftRight_zero_iff v.bv bits.val]
        rfl

/-- **Headline ELF64 Theorem 3**: `elf64.align_up` guarantees that every
    returned aligned address is `≥ value`, a multiple of `align`, strictly
    below `value + align`, and only succeeds for non-zero power-of-two `align`
    without `u64` overflow. -/
theorem align_up_sound (value align aligned : Std.U64)
    (hOk : buri_kernel.elf64.align_up value align = ok (core.option.Option.Some aligned)) :
    Elf64AlignUpSpec value align aligned := by
  unfold buri_kernel.elf64.align_up at hOk
  have hWrapMask : core.num.U64.wrapping_sub align 1#u64 = ok ⟨align.bv - 1#64⟩ := rfl
  rw [hWrapMask] at hOk
  simp only [bind_ok, lift] at hOk
  let mask : Std.U64 := ⟨align.bv - 1#64⟩
  by_cases hZero : align = 0#u64
  · simp [hZero] at hOk
  · by_cases hPow : (align &&& mask) != 0#u64
    · simp [mask, hZero, hPow] at hOk
    · simp only [mask, hZero, hPow, decide_false, Bool.false_or, Bool.false_eq_true, ↓reduceIte] at hOk
      have hWrapMax : core.num.U64.wrapping_sub core.num.U64.MAX mask =
          ok ⟨core.num.U64.MAX.bv - mask.bv⟩ := rfl
      rw [hWrapMax] at hOk
      simp only [bind_ok] at hOk
      let maxVal : Std.U64 := ⟨core.num.U64.MAX.bv - mask.bv⟩
      split at hOk
      · simp at hOk
      · rename_i hGt
        have hWrapAdd : core.num.U64.wrapping_add value mask =
            ok ⟨value.bv + (align.bv - 1#64)⟩ := rfl
        rw [hWrapAdd] at hOk
        simp only [bind_ok, ok.injEq] at hOk
        injection hOk with hOk
        have hAlignNeZeroBv : align.bv ≠ 0#64 := by
          intro h
          apply hZero
          cases align; simp at h; subst h; rfl
        have hPow2Bv : (align.bv &&& (align.bv - 1#64)) = 0#64 := by
          have hEq : (align &&& mask) = 0#u64 := by
            simp only [bne_iff_ne, ne_eq, not_not] at hPow
            exact hPow
          exact congrArg UScalar.bv hEq
        have hMaxBvVal : core.num.U64.MAX.bv.toNat = 2 ^ 64 - 1 := rfl
        have hMaxSubVal : maxVal.val = (2 ^ 64 - 1) - (align.bv - 1#64).toNat := by
          change (core.num.U64.MAX.bv - mask.bv).toNat = _
          rw [BitVec.toNat_sub_of_le]
          · rw [hMaxBvVal]
          · have hLt := mask.bv.isLt
            change mask.bv.toNat ≤ core.num.U64.MAX.bv.toNat
            rw [hMaxBvVal]; omega
        have hNoOverflowNat : value.bv.toNat + (align.bv - 1#64).toNat < 2 ^ 64 := by
          change ¬ (maxVal.val < value.val) at hGt
          change value.val + (align.bv - 1#64).toNat < 2 ^ 64
          omega
        have hProps := bv64_align_up_properties value.bv align.bv hAlignNeZeroBv hPow2Bv hNoOverflowNat
        have hAlignedBv : aligned.bv = (value.bv + (align.bv - 1#64)) &&& ~~~(align.bv - 1#64) := by
          rw [← hOk]; rfl
        have hAlignPos : 0 < align.val := by
          by_contra hLe
          apply hAlignNeZeroBv
          apply BitVec.eq_of_toNat_eq
          have h0 : (0#64 : BitVec 64).toNat = 0 := rfl
          change align.bv.toNat = 0
          change ¬ (0 < align.bv.toNat) at hLe
          omega
        refine ⟨hAlignPos, hPow2Bv, ?_, ?_, ?_⟩
        · change value.bv.toNat ≤ aligned.bv.toNat
          rw [hAlignedBv]; exact hProps.1
        · change aligned.bv.toNat % align.bv.toNat = 0
          rw [hAlignedBv]; exact hProps.2.1
        · change aligned.bv.toNat < value.bv.toNat + align.bv.toNat
          rw [hAlignedBv]; exact hProps.2.2

private theorem bv32_patch_adr_imm21 (insn : BitVec 32) (imm21 : BitVec 64)
    (hRange : imm21.sshiftRight 20 = 0#64 ∨ imm21.sshiftRight 20 = (-1#64)) :
    let imm : BitVec 32 := imm21.truncate 32
    let bits : BitVec 32 := ((imm &&& 3#32) <<< 29) ||| (((imm >>> 2) &&& 0x7ffff#32) <<< 5)
    let patched : BitVec 32 := (insn &&& ~~~0x60ffffe0#32) ||| bits
    (patched &&& 0x9f00001f#32) = (insn &&& 0x9f00001f#32) ∧
    BitVec.signExtend 64 (arm64AdrpImm21 patched) = imm21 := by
  dsimp only [arm64AdrpImm21]
  rcases hRange with h0 | h1 <;> bv_decide

/-- **Headline ELF64 Theorem 4**: `elf64.patch_adr_imm21` succeeds only when
    `imm21 ∈ [-2^20, 2^20 - 1]`, preserves all non-immediate bits (opcode + Rd),
    and encodes the exact 21-bit signed immediate in `immlo`/`immhi`. -/
theorem patch_adr_imm21_sound (insn : Std.U32) (imm21 : Std.I64) (patched : Std.U32)
    (hOk : buri_kernel.elf64.patch_adr_imm21 insn imm21 = ok (core.option.Option.Some patched)) :
    (-(2 ^ 20 : Int) ≤ imm21.val ∧ imm21.val < (2 ^ 20 : Int)) ∧
    (patched.bv &&& 0x9f00001f#32) = (insn.bv &&& 0x9f00001f#32) ∧
    BitVec.signExtend 64 (arm64AdrpImm21 patched.bv) = imm21.bv := by
  obtain ⟨fitsRes, hFitsEq, hFitsIff⟩ := fits_signed_sound imm21 21#u32
  unfold buri_kernel.elf64.patch_adr_imm21 at hOk
  rw [hFitsEq] at hOk
  simp only [bind_ok] at hOk
  cases fitsRes
  · simp at hOk
  · simp only [↓reduceIte, lift] at hOk
    have hRange : -(2 ^ 20 : Int) ≤ imm21.val ∧ imm21.val < (2 ^ 20 : Int) := by
      have h := hFitsIff.mp rfl
      unfold SignedFitsInBits at h
      simpa using h
    have hTop : imm21.bv.sshiftRight 20 = 0#64 ∨ imm21.bv.sshiftRight 20 = (-1#64) :=
      (bv64_sshiftRight_top_iff imm21.bv 20 (by omega)).mpr hRange
    have hShl29 : ∀ x : Std.U32, (x <<< 29#i32) = ok ⟨x.bv <<< 29⟩ := by
      intro x
      change UScalar.shiftLeft_IScalar x 29#i32 = ok ⟨x.bv <<< 29⟩
      unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
      simp [BitVec.shiftLeft_eq]
    have hShr2 : ∀ x : Std.U32, (x >>> 2#i32) = ok ⟨x.bv >>> 2⟩ := by
      intro x
      change UScalar.shiftRight_IScalar x 2#i32 = ok ⟨x.bv >>> 2⟩
      unfold UScalar.shiftRight_IScalar UScalar.shiftRight
      simp [BitVec.ushiftRight_eq]
    have hShl5 : ∀ x : Std.U32, (x <<< 5#i32) = ok ⟨x.bv <<< 5⟩ := by
      intro x
      change UScalar.shiftLeft_IScalar x 5#i32 = ok ⟨x.bv <<< 5⟩
      unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
      simp [BitVec.shiftLeft_eq]
    simp only [hShl29, hShr2, hShl5, bind_ok, ok.injEq] at hOk
    injection hOk with hOk
    have hBv := bv32_patch_adr_imm21 insn.bv imm21.bv hTop
    have hHcastBv : (IScalar.hcast .U32 imm21).bv = imm21.bv.truncate 32 := by
      unfold IScalar.hcast
      change BitVec.signExtend 32 imm21.bv = BitVec.truncate 32 imm21.bv
      bv_decide
    have hPatchedBv : patched.bv =
        (insn.bv &&& ~~~0x60ffffe0#32) |||
        (((imm21.bv.truncate 32 &&& 3#32) <<< 29) |||
          (((imm21.bv.truncate 32 >>> 2) &&& 0x7ffff#32) <<< 5)) := by
      rw [← hOk]
      simp only [UScalar.bv_or, UScalar.bv_and, UScalar.bv_not, hHcastBv]
      rfl
    rw [hPatchedBv]
    exact ⟨hRange, hBv.1, hBv.2⟩

end BuriKernel.Verification.Elf64
