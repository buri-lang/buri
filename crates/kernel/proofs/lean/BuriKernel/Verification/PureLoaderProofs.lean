import BuriKernel.Verification.PureLoaderSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Runtime JIT Loader Kernel

Every theorem below proves exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.pure_loader.*`), shared directly with
`cli/runtime/loader.rs` via `cli/runtime/pure_loader.rs`:

1. `page_align_up_sound`: whenever `page_align_up size page = ok (Some aligned)`,
   `page` is a non-zero power of two, `size ≤ aligned`, `aligned % page = 0`,
   and `aligned < size + page`.
2. `compute_wx_layout_non_overlapping`: whenever `compute_wx_layout text_len
   consts_len data_len page = ok (Some layout)`, `text_len ≤ layout.const_at`,
   `layout.const_at + consts_len ≤ layout.data_at`,
   `layout.data_at + data_len ≤ layout.total`, and `const_at`, `data_at`,
   `total` are all multiples of `page` (W^X separation guaranteed).
3. `reader_take_span_in_bounds`: whenever `reader_take_span pos n len =
   ok (Some (start, next))`, `start = pos`, `next = pos + n` without `usize`
   overflow, and `next ≤ len`.
4. `encode_arm64_branch26_rel_sound`: `encode_arm64_branch26_rel from_pc to_pc`
   succeeds iff `delta = to_pc - from_pc` (signed 64-bit wrapping difference)
   is 4-byte aligned and in `[-128 MiB, +128 MiB - 4]`, and when it succeeds,
   the returned word preserves the `ARM64_B` opcode (`0x1400_0000`) and
   decodes back to `delta` exactly (verified via `bv_decide`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.pure_loader

namespace BuriKernel.Verification.PureLoader

private theorem uscalar_eq_of_bv_eq {ty : UScalarTy} {a b : UScalar ty}
    (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem i64_eq_of_bv_eq {a b : Std.I64} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem u32_eq_of_bv_eq {a b : Std.U32} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem i64_mk_val (bv : BitVec 64) : (⟨bv⟩ : Std.I64).val = bv.toInt := rfl

private theorem usize_max_val :
    core.num.Usize.MAX.bv.toNat = 2 ^ System.Platform.numBits - 1 := by
  change Usize.max = 2 ^ System.Platform.numBits - 1
  simp only [Usize.max, Usize.numBits, UScalarTy.numBits]

/-! ## Generic Bit-Vector Lemmas for `usize` Power-of-Two Alignment & Checked Add -/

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

private theorem usize_checked_add_some_eq (a b sum : Std.Usize)
    (hSome : core.num.Usize.checked_add a b = ok (core.option.Option.Some sum)) :
    sum.val = a.val + b.val := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize, bind_ok] at hSome
  by_cases hOv : a.val + b.val ≥ 2 ^ UScalarTy.Usize.numBits
  · have hOvTrue : (UScalar.overflowing_add a b).2 = true := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_true_eq]
      exact hOv
    cases hPair : UScalar.overflowing_add a b with
    | mk s ov =>
      rw [hPair] at hOvTrue hSome
      subst hOvTrue
      simp at hSome
  · have hOvFalse : (UScalar.overflowing_add a b).2 = false := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_false_iff_not]
      exact hOv
    have hAddMod : (UScalar.overflowing_add a b).1.val =
        (a.val + b.val) % 2 ^ UScalarTy.Usize.numBits := by
      unfold UScalar.overflowing_add
      exact BitVec.toNat_add a.bv b.bv
    cases hPair : UScalar.overflowing_add a b with
    | mk s ov =>
      rw [hPair] at hOvFalse hSome hAddMod
      subst hOvFalse
      have hOpt : some s = some sum := by
        have hSome' : ok (core.option.Option.Some s) = ok (core.option.Option.Some sum) := hSome
        simpa only [ok.injEq] using hSome'
      have hEq : s = sum := Option.some.inj hOpt
      subst hEq
      rw [hAddMod]
      exact Nat.mod_eq_of_lt (by omega)

private theorem page_align_up_total (size page : Std.Usize) :
    ∃ r : core.option.Option Std.Usize, page_align_up size page = ok r := by
  unfold page_align_up
  let mask : Std.Usize := ⟨UScalar.bv page - UScalar.bv (1#usize : Std.Usize)⟩
  have hSub : core.num.Usize.wrapping_sub page 1#usize = ok mask := rfl
  rw [hSub, bind_ok]
  simp only [lift, bind_ok]
  split
  · exact ⟨core.option.Option.None, rfl⟩
  · let maxVal : Std.Usize := ⟨UScalar.bv core.num.Usize.MAX - UScalar.bv mask⟩
    have hMax : core.num.Usize.wrapping_sub core.num.Usize.MAX mask = ok maxVal := rfl
    rw [hMax, bind_ok]
    split
    · exact ⟨core.option.Option.None, rfl⟩
    · let sumVal : Std.Usize := ⟨UScalar.bv size + UScalar.bv mask⟩
      have hAdd : core.num.Usize.wrapping_add size mask = ok sumVal := rfl
      rw [hAdd, bind_ok]
      exact ⟨_, rfl⟩

private theorem usize_checked_add_total (a b : Std.Usize) :
    ∃ r : core.option.Option Std.Usize, core.num.Usize.checked_add a b = ok r := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize, bind_ok]
  cases UScalar.overflowing_add a b with
  | mk s ov =>
    cases ov
    · exact ⟨core.option.Option.Some s, rfl⟩
    · exact ⟨core.option.Option.None, rfl⟩

/-! ## Bit-Vector Helper Lemmas for ARM64 `b <imm26>` Encoding -/

private theorem i64_shr_i32_ok (v : Std.I64) (s : Std.I32)
    (hGe : 0 ≤ s.val) (hLt : s.toNat < 64) :
    (v >>> s) = ok (⟨v.bv.sshiftRight s.toNat⟩ : Std.I64) := by
  change IScalar.shiftRight_IScalar v s = ok ⟨v.bv.sshiftRight s.toNat⟩
  unfold IScalar.shiftRight_IScalar IScalar.shiftRight
  have hLtInt : s.val < 64 := by
    have hToNat : (s.toNat : Int) = s.val := Int.toNat_of_nonneg hGe
    omega
  simp [hGe, hLtInt]

private theorem i64_hcast_u32_bv (x : Std.I64) :
    U32.bv (IScalar.hcast .U32 x) = x.bv.truncate 32 := by
  change x.bv.signExtend 32 = x.bv.truncate 32
  bv_decide

private theorem bv_arm64_b26_roundtrip (deltaBytes : BitVec 64)
    (hAlign : (deltaBytes &&& 3#64) = 0#64)
    (hLo : BitVec.sle (-33554432#64) (deltaBytes.sshiftRight 2))
    (hHi : BitVec.sle (deltaBytes.sshiftRight 2) 33554431#64) :
    let words := deltaBytes.sshiftRight 2
    let word : BitVec 32 := 0x14000000#32 ||| (words.truncate 32 &&& 0x03ffffff#32)
    (word &&& 0xfc000000#32) = 0x14000000#32 ∧
    arm64B26ImmBytes word = deltaBytes := by
  dsimp only [arm64B26ImmBytes]
  bv_decide

/-! ## Headline Theorems -/

/-- **Headline PureLoader Theorem 1**: `pure_loader::page_align_up` guarantees
    that every returned aligned `usize` offset is `≥ size`, a multiple of
    `page`, strictly below `size + page`, and only succeeds for non-zero
    power-of-two `page` without `usize` overflow. -/
theorem page_align_up_sound (size page aligned : Std.Usize)
    (hOk : page_align_up size page = ok (core.option.Option.Some aligned)) :
    PageAlignUpSpec size page aligned := by
  unfold page_align_up at hOk
  have hWrapMask : core.num.Usize.wrapping_sub page 1#usize =
      ok (⟨page.bv - 1#System.Platform.numBits⟩ : Std.Usize) := by
    apply congrArg ok
    apply uscalar_eq_of_bv_eq
    let oneBv : BitVec System.Platform.numBits := (1#usize : Std.Usize).bv
    change page.bv - oneBv = page.bv - 1#System.Platform.numBits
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
  let mask : Std.Usize := ⟨page.bv - 1#System.Platform.numBits⟩
  by_cases hZero : page = 0#usize
  · simp [hZero] at hOk
  · by_cases hPow : (page &&& mask) != 0#usize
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
        have hWrapAdd : core.num.Usize.wrapping_add size mask =
            ok ⟨size.bv + (page.bv - 1#System.Platform.numBits)⟩ := rfl
        rw [hWrapAdd] at hOk
        simp only [bind_ok, ok.injEq] at hOk
        injection hOk with hOk
        have hPageNeZeroBv : page.bv ≠ 0#System.Platform.numBits := by
          intro h
          apply hZero
          cases page; simp at h; subst h; rfl
        have hPow2Bv : (page.bv &&& (page.bv - 1#System.Platform.numBits)) =
            0#System.Platform.numBits := by
          have hEq : (page &&& mask) = 0#usize := by
            simp only [bne_iff_ne, ne_eq, not_not] at hPow
            exact hPow
          exact congrArg UScalar.bv hEq
        have hMaxBvVal : core.num.Usize.MAX.bv.toNat = 2 ^ System.Platform.numBits - 1 :=
          usize_max_val
        have hMaxSubVal : maxVal.val =
            (2 ^ System.Platform.numBits - 1) - (page.bv - 1#System.Platform.numBits).toNat := by
          change (core.num.Usize.MAX.bv - mask.bv).toNat = _
          rw [BitVec.toNat_sub_of_le]
          · rw [hMaxBvVal]
          · have hLt := mask.bv.isLt
            change mask.bv.toNat ≤ core.num.Usize.MAX.bv.toNat
            rw [hMaxBvVal]; omega
        have hNoOverflowNat :
            size.bv.toNat + (page.bv - 1#System.Platform.numBits).toNat <
              2 ^ System.Platform.numBits := by
          have hPos : 0 < 2 ^ System.Platform.numBits := Nat.pow_pos (by omega)
          have hMaskLt : (page.bv - 1#System.Platform.numBits).toNat < 2 ^ System.Platform.numBits :=
            mask.bv.isLt
          change ¬ (maxVal.val < size.val) at hGt
          change size.val + (page.bv - 1#System.Platform.numBits).toNat <
            2 ^ System.Platform.numBits
          omega
        have hProps := bv_align_up_properties size.bv page.bv hPageNeZeroBv hPow2Bv hNoOverflowNat
        have hAlignedBv : aligned.bv =
            (size.bv + (page.bv - 1#System.Platform.numBits)) &&&
              ~~~(page.bv - 1#System.Platform.numBits) := by
          rw [← hOk]; rfl
        have hPagePos : 0 < page.val := by
          by_contra hLe
          apply hPageNeZeroBv
          apply BitVec.eq_of_toNat_eq
          have h0 : (0#System.Platform.numBits).toNat = 0 := by simp
          change page.bv.toNat = 0
          change ¬ (0 < page.bv.toNat) at hLe
          omega
        refine ⟨hPagePos, hPow2Bv, ?_, ?_, ?_⟩
        · change size.bv.toNat ≤ aligned.bv.toNat
          rw [hAlignedBv]; exact hProps.1
        · change aligned.bv.toNat % page.bv.toNat = 0
          rw [hAlignedBv]; exact hProps.2.1
        · change aligned.bv.toNat < size.bv.toNat + page.bv.toNat
          rw [hAlignedBv]; exact hProps.2.2

/-- **Headline PureLoader Theorem 2**: `pure_loader::compute_wx_layout`
    guarantees W^X region separation: `text_len ≤ const_at`,
    `const_at + consts_len ≤ data_at`, `data_at + data_len ≤ total`, and
    `const_at`, `data_at`, `total` are all multiples of `page`. -/
theorem compute_wx_layout_non_overlapping
    (text_len consts_len data_len page : Std.Usize)
    (layout : WxLayout)
    (hOk : compute_wx_layout text_len consts_len data_len page =
      ok (core.option.Option.Some layout)) :
    WxLayoutNonOverlappingSpec text_len consts_len data_len page layout := by
  unfold compute_wx_layout at hOk
  obtain ⟨r0, hR0⟩ := page_align_up_total text_len page
  rw [hR0, bind_ok] at hOk
  cases r0 with
  | none => simp at hOk
  | some const_at =>
    dsimp only at hOk
    have hConstAlign := page_align_up_sound text_len page const_at hR0
    obtain ⟨r1, hR1⟩ := usize_checked_add_total const_at consts_len
    rw [hR1, bind_ok] at hOk
    cases r1 with
    | none => simp at hOk
    | some const_end =>
      dsimp only at hOk
      have hConstEnd := usize_checked_add_some_eq const_at consts_len const_end hR1
      obtain ⟨r2, hR2⟩ := page_align_up_total const_end page
      rw [hR2, bind_ok] at hOk
      cases r2 with
      | none => simp at hOk
      | some data_at =>
        dsimp only at hOk
        have hDataAlign := page_align_up_sound const_end page data_at hR2
        obtain ⟨r3, hR3⟩ := usize_checked_add_total data_at data_len
        rw [hR3, bind_ok] at hOk
        cases r3 with
        | none => simp at hOk
        | some data_end =>
          dsimp only at hOk
          have hDataEnd := usize_checked_add_some_eq data_at data_len data_end hR3
          obtain ⟨r4, hR4⟩ := page_align_up_total data_end page
          rw [hR4, bind_ok] at hOk
          cases r4 with
          | none => simp at hOk
          | some total =>
            dsimp only at hOk
            have hTotalAlign := page_align_up_sound data_end page total hR4
            have hOpt : some ({ const_at, data_at, total } : WxLayout) = some layout := by
              simpa only [ok.injEq] using hOk
            have hLayoutEq : ({ const_at, data_at, total } : WxLayout) = layout :=
              Option.some.inj hOpt
            subst hLayoutEq
            refine ⟨hConstAlign.1, hConstAlign.2.1, hConstAlign.2.2.1, ?_, ?_,
              hConstAlign.2.2.2.1, hDataAlign.2.2.2.1, hTotalAlign.2.2.2.1⟩
            · dsimp only
              have h1 := hDataAlign.2.2.1
              omega
            · dsimp only
              have h2 := hTotalAlign.2.2.1
              omega

/-- **Headline PureLoader Theorem 3**: `pure_loader::reader_take_span`
    guarantees that whenever it returns `Some (start, next)`, `start = pos`,
    `next = pos + n` with no `usize` overflow, and `next ≤ len`. -/
theorem reader_take_span_in_bounds (pos n len start next : Std.Usize)
    (hOk : reader_take_span pos n len = ok (core.option.Option.Some (start, next))) :
    ReaderTakeSpanSpec pos n len start next := by
  unfold reader_take_span at hOk
  obtain ⟨r, hR⟩ := usize_checked_add_total pos n
  rw [hR, bind_ok] at hOk
  cases r with
  | none => simp at hOk
  | some endPos =>
    dsimp only at hOk
    have hEndEq := usize_checked_add_some_eq pos n endPos hR
    split at hOk
    · rename_i hLe
      have hOpt : some (pos, endPos) = some (start, next) := by
        simpa only [ok.injEq] using hOk
      have hPair : (pos, endPos) = (start, next) := Option.some.inj hOpt
      cases hPair
      exact ⟨rfl, hEndEq, hLe⟩
    · simp at hOk

/-- **Headline PureLoader Theorem 4**: `pure_loader::encode_arm64_branch26_rel`
    enforces exact 4-byte alignment and signed `±128 MiB` range
    (`[-2^25, 2^25 - 1]` words), preserves the `ARM64_B` (`0x1400_0000`) opcode
    in bits `26..31`, and invertibly encodes `delta = to_pc - from_pc`. -/
theorem encode_arm64_branch26_rel_sound (from_pc to_pc : Std.U64) :
    let delta : BitVec 64 := to_pc.bv - from_pc.bv
    let words : BitVec 64 := delta.sshiftRight 2
    (((delta &&& 3#64) = 0#64 ∧
      BitVec.sle (-33554432#64) words ∧
      BitVec.sle words 33554431#64) →
      ∃ word : Std.U32,
        encode_arm64_branch26_rel from_pc to_pc = ok (core.option.Option.Some word) ∧
        (word.bv &&& 0xfc000000#32) = ARM64_B.bv ∧
        arm64B26ImmBytes word.bv = delta) ∧
    (((delta &&& 3#64) ≠ 0#64 ∨
      ¬ BitVec.sle (-33554432#64) words ∨
      ¬ BitVec.sle words 33554431#64) →
      encode_arm64_branch26_rel from_pc to_pc = ok core.option.Option.None) := by
  intro delta words
  have hOpEq : (0x14000000#32 : BitVec 32) = ARM64_B.bv := by
    unfold ARM64_B; decide
  have hWrapSub : core.num.U64.wrapping_sub to_pc from_pc = ok (⟨delta⟩ : Std.U64) := rfl
  have hCastDelta : UScalar.hcast .I64 (⟨delta⟩ : Std.U64) = (⟨delta⟩ : Std.I64) := by
    apply i64_eq_of_bv_eq
    change BitVec.zeroExtend 64 delta = delta
    bv_decide
  let deltaScalar : Std.I64 := ⟨delta⟩
  let wordsScalar : Std.I64 := ⟨words⟩
  constructor
  · intro ⟨hAlign, hLo, hHi⟩
    have hBv := bv_arm64_b26_roundtrip delta hAlign hLo hHi
    have hMaskEq : (deltaScalar &&& 3#i64) = 0#i64 := by
      apply i64_eq_of_bv_eq
      exact hAlign
    have hNotLo : ¬ (wordsScalar < ARM64_B26_MIN_WORDS) := by
      intro hLt
      have hLtInt : words.toInt < -33554432 := by
        simpa [wordsScalar, i64_mk_val, ARM64_B26_MIN_WORDS, IScalar.lt_equiv] using hLt
      have hLeInt : (-33554432 : Int) ≤ words.toInt := by
        rw [BitVec.sle_eq_decide] at hLo
        simpa using hLo
      omega
    have hNotHi : ¬ (wordsScalar > ARM64_B26_MAX_WORDS) := by
      intro hGt
      have hGtInt : 33554431 < words.toInt := by
        simpa [wordsScalar, i64_mk_val, ARM64_B26_MAX_WORDS, IScalar.lt_equiv] using hGt
      have hLeInt : words.toInt ≤ 33554431 := by
        rw [BitVec.sle_eq_decide] at hHi
        simpa using hHi
      omega
    let resultWord : Std.U32 :=
      ⟨0x14000000#32 ||| (words.truncate 32 &&& 0x03ffffff#32)⟩
    refine ⟨resultWord, ?_, by rw [← hOpEq]; exact hBv.1, hBv.2⟩
    unfold encode_arm64_branch26_rel
    rw [hWrapSub, bind_ok]
    simp only [lift, bind_ok]
    rw [hCastDelta]
    rw [i64_shr_i32_ok deltaScalar 2#i32 (by decide) (by decide)]
    simp only [bind_ok]
    change (if (((deltaScalar &&& 3#i64) != 0#i64) || (wordsScalar < ARM64_B26_MIN_WORDS)) ||
        (wordsScalar > ARM64_B26_MAX_WORDS)
      then ok core.option.Option.None
      else ok (core.option.Option.Some (ARM64_B ||| (IScalar.hcast .U32 wordsScalar &&& 67108863#u32)))) =
      ok (core.option.Option.Some resultWord)
    simp only [hMaskEq, bne_self_eq_false, hNotLo, hNotHi, decide_false, Bool.or_self,
      Bool.false_eq_true, ↓reduceIte]
    apply congrArg ok
    apply congrArg core.option.Option.Some
    apply u32_eq_of_bv_eq
    change U32.bv ARM64_B ||| (U32.bv (IScalar.hcast .U32 wordsScalar) &&& U32.bv 67108863#u32) =
      0x14000000#32 ||| (words.truncate 32 &&& 0x03ffffff#32)
    rw [← hOpEq, i64_hcast_u32_bv wordsScalar]
    rfl
  · intro hBad
    unfold encode_arm64_branch26_rel
    rw [hWrapSub, bind_ok]
    simp only [lift, bind_ok]
    rw [hCastDelta]
    rw [i64_shr_i32_ok deltaScalar 2#i32 (by decide) (by decide)]
    simp only [bind_ok]
    change (if (((deltaScalar &&& 3#i64) != 0#i64) || (wordsScalar < ARM64_B26_MIN_WORDS)) ||
        (wordsScalar > ARM64_B26_MAX_WORDS)
      then ok core.option.Option.None
      else ok (core.option.Option.Some (ARM64_B ||| (IScalar.hcast .U32 wordsScalar &&& 67108863#u32)))) =
      ok core.option.Option.None
    rcases hBad with hUnalign | hLo | hHi
    · have hNe : (deltaScalar &&& 3#i64) ≠ 0#i64 := by
        intro hEq
        exact hUnalign (congrArg IScalar.bv hEq)
      simp [hNe]
    · have hLt : wordsScalar < ARM64_B26_MIN_WORDS := by
        rw [BitVec.sle_eq_decide] at hLo
        have hLtInt : words.toInt < -33554432 := by
          simp only [decide_eq_true_eq, not_le] at hLo
          simpa using hLo
        simpa [wordsScalar, i64_mk_val, ARM64_B26_MIN_WORDS, IScalar.lt_equiv] using hLtInt
      simp [hLt]
    · have hGt : wordsScalar > ARM64_B26_MAX_WORDS := by
        rw [BitVec.sle_eq_decide] at hHi
        have hGtInt : 33554431 < words.toInt := by
          simp only [decide_eq_true_eq, not_le] at hHi
          simpa using hHi
        simpa [wordsScalar, i64_mk_val, ARM64_B26_MAX_WORDS, IScalar.lt_equiv] using hGtInt
      simp [hGt]

end BuriKernel.Verification.PureLoader
