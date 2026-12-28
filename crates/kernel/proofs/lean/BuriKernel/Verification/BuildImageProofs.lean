import BuriKernel.Verification.BuildImageSpec
import BuriKernel.Verification.Elf64Proofs
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's ARM64 Build-Image Linker Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.build_image.*`), called directly by
`cli/src/build/image.rs`:

1. `encode_arm64_branch26_sound`: enforces 4-byte alignment and signed `±128 MiB`
   range, preserves the top 6 opcode bits, and recovers the exact signed byte
   displacement.
2. `encode_arm64_page21_sound`: enforces signed 21-bit `±4 GiB` page-delta
   bounds, preserves `ADRP` opcode and `Rd`, and recovers the exact signed
   21-bit page delta.
3. `verify_strip_holes_sound`: returns `ok true` iff every hole is non-empty,
   within `0..section_len`, and all holes are sorted and pairwise disjoint.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.build_image
open BuriKernel.Verification.Elf64
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.BuildImage

/-! ## Helper Bit-Vector & Slice Lemmas -/

private theorem bv_branch26_sound (opcodeBv : BitVec 32) (deltaBv : BitVec 64)
    (hAlign : (deltaBv &&& 3#64) = 0#64)
    (hRange : (deltaBv.sshiftRight 2).sshiftRight 25 = 0#64 ∨
              (deltaBv.sshiftRight 2).sshiftRight 25 = (-1#64)) :
    let words : BitVec 64 := deltaBv.sshiftRight 2
    let encoded : BitVec 32 := (opcodeBv &&& 0xfc000000#32) ||| (words.truncate 32 &&& 0x03ffffff#32)
    (encoded &&& 0xfc000000#32) = (opcodeBv &&& 0xfc000000#32) ∧
    BitVec.signExtend 64 (arm64Branch26Imm encoded) = words ∧
    (words <<< 2) = deltaBv := by
  dsimp only [arm64Branch26Imm]
  rcases hRange with h0 | h1 <;> bv_decide

private theorem bv_page21_sound (wordBv : BitVec 32) (pcBv targetBv : BitVec 64)
    (hRange : ((targetBv >>> 12) - (pcBv >>> 12)).sshiftRight 20 = 0#64 ∨
              ((targetBv >>> 12) - (pcBv >>> 12)).sshiftRight 20 = (-1#64)) :
    let pages : BitVec 64 := (targetBv >>> 12) - (pcBv >>> 12)
    let p : BitVec 32 := pages.truncate 32
    let encoded : BitVec 32 :=
      ((wordBv &&& 0x9f00001f#32) ||| ((p &&& 3#32) <<< 29)) ||| (((p >>> 2) &&& 0x7ffff#32) <<< 5)
    (encoded &&& 0x9f00001f#32) = (wordBv &&& 0x9f00001f#32) ∧
    BitVec.signExtend 64 (arm64AdrpImm21 encoded) = pages := by
  dsimp only [arm64AdrpImm21]
  rcases hRange with h0 | h1 <;> bv_decide

private theorem bv_page_delta_toInt (pcBv targetBv : BitVec 64) :
    ((targetBv >>> 12) - (pcBv >>> 12)).toInt =
      (targetBv.toNat / 4096 : Int) - (pcBv.toNat / 4096 : Int) := by
  have hTarget : (targetBv >>> 12).toNat = targetBv.toNat / 4096 := by
    rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]
  have hPc : (pcBv >>> 12).toNat = pcBv.toNat / 4096 := by
    rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]
  have hTargetLt : targetBv.toNat / 4096 < 2 ^ 52 := by
    have := targetBv.isLt; omega
  have hPcLt : pcBv.toNat / 4096 < 2 ^ 52 := by
    have := pcBv.isLt; omega
  rw [BitVec.toInt_eq_toNat_cond]
  by_cases hGe : (pcBv >>> 12).toNat ≤ (targetBv >>> 12).toNat
  · have hSubNat : ((targetBv >>> 12) - (pcBv >>> 12)).toNat =
        (targetBv >>> 12).toNat - (pcBv >>> 12).toNat :=
      BitVec.toNat_sub_of_le (BitVec.le_def.mpr hGe)
    have hSmall : 2 * ((targetBv >>> 12) - (pcBv >>> 12)).toNat < 2 ^ 64 := by omega
    split_ifs <;> omega
  · have hSubNat : ((targetBv >>> 12) - (pcBv >>> 12)).toNat =
        2 ^ 64 - (pcBv >>> 12).toNat + (targetBv >>> 12).toNat := by
      rw [BitVec.toNat_sub]
      omega
    have hLarge : ¬ (2 * ((targetBv >>> 12) - (pcBv >>> 12)).toNat < 2 ^ 64) := by omega
    split_ifs <;> omega

private theorem iscalar_hcast_u32_bv (x : Std.I64) :
    (IScalar.hcast .U32 x).bv = x.bv.truncate 32 := by
  unfold IScalar.hcast
  change BitVec.signExtend 32 x.bv = BitVec.truncate 32 x.bv
  bv_decide

private theorem uscalar_hcast_i64_bv (x : Std.U64) :
    (UScalar.hcast .I64 x).bv = x.bv := by
  unfold UScalar.hcast
  change BitVec.setWidth 64 x.bv = x.bv
  bv_decide

private theorem bv_words_mul4_eq (wordsBv : BitVec 64)
    (hRange : -(2 ^ 25 : Int) ≤ wordsBv.toInt ∧ wordsBv.toInt < (2 ^ 25 : Int)) :
    (wordsBv <<< 2).toInt = wordsBv.toInt * 4 := by
  rw [BitVec.toInt_eq_toNat_cond] at hRange
  rw [BitVec.toInt_eq_toNat_cond, BitVec.toInt_eq_toNat_cond]
  by_cases hNeg : 2 * wordsBv.toNat < 2 ^ 64
  · simp only [hNeg, ↓reduceIte] at hRange ⊢
    have hShl : (wordsBv <<< 2).toNat = wordsBv.toNat * 4 := by
      rw [BitVec.toNat_shiftLeft, Nat.shiftLeft_eq]
      exact Nat.mod_eq_of_lt (by omega)
    have hSmall : 2 * (wordsBv <<< 2).toNat < 2 ^ 64 := by omega
    split_ifs <;> omega
  · simp only [hNeg, ↓reduceIte] at hRange ⊢
    have hBound : wordsBv.toNat < 2 ^ 64 := wordsBv.isLt
    have hShl : (wordsBv <<< 2).toNat = wordsBv.toNat * 4 - 3 * 2 ^ 64 := by
      rw [BitVec.toNat_shiftLeft, Nat.shiftLeft_eq]
      have hMul : wordsBv.toNat * 4 = 3 * 2 ^ 64 + (wordsBv.toNat * 4 - 3 * 2 ^ 64) := by omega
      have hRemLt : wordsBv.toNat * 4 - 3 * 2 ^ 64 < 2 ^ 64 := by omega
      conv_lhs => rw [hMul]
      rw [Nat.mul_add_mod_self_right, Nat.mod_eq_of_lt hRemLt]
    have hLarge : ¬ (2 * (wordsBv <<< 2).toNat < 2 ^ 64) := by omega
    split_ifs <;> omega

private theorem slice_get_cases {α : Type _} (slice : Slice α) (idx : Std.Usize) :
    (∃ (hIn : idx.val < slice.val.length),
      core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT α) slice idx =
        ok (some (slice.val[idx.val]'hIn))) ∨
    (slice.val.length ≤ idx.val ∧
      core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT α) slice idx = ok none) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  by_cases hIn : idx.val < slice.val.length
  · have hLt : idx < Slice.len slice := by simpa [Slice.len] using hIn
    have hGetElem : slice[idx]? = some (slice.val[idx.val]'hIn) := by
      change slice.val[idx.val]? = some (slice.val[idx.val]'hIn)
      exact List.getElem?_eq_getElem hIn
    left
    refine ⟨hIn, ?_⟩
    simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]
  · have hNotLt : ¬ (idx < Slice.len slice) := by simpa [Slice.len] using hIn
    right
    refine ⟨Nat.le_of_not_lt hIn, ?_⟩
    simp only [hNotLt, ↓reduceIte]

/-! ## Headline Theorems -/

/-- **Headline Build-Image Theorem 1**: `build_image.encode_arm64_branch26`
    succeeds only when `delta_bytes` is 4-byte aligned and within `±128 MiB`,
    preserves the top 6 opcode bits, and encodes the exact signed 26-bit word
    displacement. -/
theorem encode_arm64_branch26_sound (opcode : Std.U32) (delta_bytes : Std.I64)
    (encoded : Std.U32)
    (hOk : buri_kernel.build_image.encode_arm64_branch26 opcode delta_bytes =
      ok (core.option.Option.Some encoded)) :
    Branch26EncodingValid opcode delta_bytes encoded := by
  unfold buri_kernel.build_image.encode_arm64_branch26 at hOk
  simp only [lift, bind_ok] at hOk
  have hShr2 : (delta_bytes >>> 2#i32) = ok ⟨delta_bytes.bv.sshiftRight 2⟩ := by
    change IScalar.shiftRight_IScalar delta_bytes 2#i32 = ok ⟨delta_bytes.bv.sshiftRight 2⟩
    unfold IScalar.shiftRight_IScalar IScalar.shiftRight
    simp [BitVec.sshiftRight_eq]
  rw [hShr2] at hOk
  simp only [bind_ok] at hOk
  let words : Std.I64 := ⟨delta_bytes.bv.sshiftRight 2⟩
  obtain ⟨fitsRes, hFitsEq, hFitsIff⟩ := fits_signed_sound words 26#u32
  change (do
    let in_range ← buri_kernel.elf64.fits_signed words 26#u32
    if ((delta_bytes &&& 3#i64) != 0#i64) || !in_range
    then ok core.option.Option.None
    else _) = ok (core.option.Option.Some encoded) at hOk
  rw [hFitsEq] at hOk
  simp only [bind_ok] at hOk
  split at hOk
  · simp at hOk
  · rename_i hCond
    simp only [Bool.or_eq_true, bne_iff_ne, ne_eq, Bool.not_eq_true', not_or, not_not] at hCond
    rcases hCond with ⟨hAlignEq, hFitsTrue⟩
    have hAlignBv : (delta_bytes.bv &&& 3#64) = 0#64 := congrArg IScalar.bv hAlignEq
    have hFitsResTrue : fitsRes = true := by
      cases fitsRes
      · contradiction
      · rfl
    have hRangeWords : -(2 ^ 25 : Int) ≤ words.val ∧ words.val < (2 ^ 25 : Int) := by
      have h := hFitsIff.mp hFitsResTrue
      unfold SignedFitsInBits at h
      simpa using h
    have hTop : words.bv.sshiftRight 25 = 0#64 ∨ words.bv.sshiftRight 25 = (-1#64) := by
      have hToInt : words.bv.toInt = words.val := rfl
      have hIff := bv64_sshiftRight_top_iff words.bv 25 (by omega)
      rw [hToInt] at hIff
      exact hIff.mpr hRangeWords
    simp only [ok.injEq] at hOk
    injection hOk with hOk
    have hEncodedBv : encoded.bv =
        (opcode.bv &&& 0xfc000000#32) ||| (words.bv.truncate 32 &&& 0x03ffffff#32) := by
      rw [← hOk]
      simp only [UScalar.bv_or, UScalar.bv_and, iscalar_hcast_u32_bv]
      rfl
    have hBv := bv_branch26_sound opcode.bv delta_bytes.bv hAlignBv hTop
    have hMul4 := bv_words_mul4_eq words.bv hRangeWords
    have hDeltaEq : words.val * 4 = delta_bytes.val := by
      change words.bv.toInt * 4 = delta_bytes.bv.toInt
      rw [← hMul4, hBv.2.2]
    unfold Branch26EncodingValid
    rw [hEncodedBv]
    refine ⟨?_, by omega, by omega, hBv.1, ?_⟩
    · rw [← hDeltaEq]; omega
    · rw [hBv.2.1]; exact hDeltaEq

/-- **Headline Build-Image Theorem 2**: `build_image.encode_arm64_page21`
    enforces signed 21-bit `±4 GiB` page-delta bounds, preserves `ADRP` opcode
    and destination register, and recovers the exact signed 21-bit page delta. -/
theorem encode_arm64_page21_sound (word : Std.U32) (pc target : Std.U64)
    (encoded : Std.U32)
    (hOk : buri_kernel.build_image.encode_arm64_page21 word pc target =
      ok (core.option.Option.Some encoded)) :
    Page21EncodingValid word pc target encoded := by
  unfold buri_kernel.build_image.encode_arm64_page21 at hOk
  have hShr12 : ∀ x : Std.U64, (x >>> 12#i32) = ok ⟨x.bv >>> 12⟩ := by
    intro x
    change UScalar.shiftRight_IScalar x 12#i32 = ok ⟨x.bv >>> 12⟩
    unfold UScalar.shiftRight_IScalar UScalar.shiftRight
    simp [BitVec.ushiftRight_eq]
  have hWrapSub : core.num.U64.wrapping_sub ⟨target.bv >>> 12⟩ ⟨pc.bv >>> 12⟩ =
      ok ⟨(target.bv >>> 12) - (pc.bv >>> 12)⟩ := rfl
  simp only [hShr12, hWrapSub, lift, bind_ok] at hOk
  let pages : Std.I64 :=
    UScalar.hcast .I64 (⟨(target.bv >>> 12) - (pc.bv >>> 12)⟩ : Std.U64)
  have hPagesBv : pages.bv = (target.bv >>> 12) - (pc.bv >>> 12) :=
    uscalar_hcast_i64_bv _
  obtain ⟨fitsRes, hFitsEq, hFitsIff⟩ := fits_signed_sound pages 21#u32
  change (do
    let b ← buri_kernel.elf64.fits_signed pages 21#u32
    if b then _ else ok core.option.Option.None) =
    ok (core.option.Option.Some encoded) at hOk
  rw [hFitsEq] at hOk
  simp only [bind_ok] at hOk
  cases fitsRes
  · simp at hOk
  · simp only [↓reduceIte] at hOk
    have hRange : -(2 ^ 20 : Int) ≤ pages.val ∧ pages.val < (2 ^ 20 : Int) := by
      have h := hFitsIff.mp rfl
      unfold SignedFitsInBits at h
      simpa using h
    have hTop : pages.bv.sshiftRight 20 = 0#64 ∨ pages.bv.sshiftRight 20 = (-1#64) := by
      have hToInt : pages.bv.toInt = pages.val := rfl
      have hIff := bv64_sshiftRight_top_iff pages.bv 20 (by omega)
      rw [hToInt] at hIff
      exact hIff.mpr hRange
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
    have hTop' : ((target.bv >>> 12) - (pc.bv >>> 12)).sshiftRight 20 = 0#64 ∨
        ((target.bv >>> 12) - (pc.bv >>> 12)).sshiftRight 20 = (-1#64) := by
      simpa [hPagesBv] using hTop
    have hBv := bv_page21_sound word.bv pc.bv target.bv hTop'
    have hDelta := bv_page_delta_toInt pc.bv target.bv
    have hPageVal : pages.val = (target.val / 4096 : Int) - (pc.val / 4096 : Int) := by
      change pages.bv.toInt = _
      rw [hPagesBv, hDelta]
      rfl
    have hEncodedBv : encoded.bv =
        ((word.bv &&& 0x9f00001f#32) ||| ((((target.bv >>> 12) - (pc.bv >>> 12)).truncate 32 &&& 3#32) <<< 29)) |||
          (((((target.bv >>> 12) - (pc.bv >>> 12)).truncate 32 >>> 2) &&& 0x7ffff#32) <<< 5) := by
      rw [← hOk]
      simp only [UScalar.bv_or, UScalar.bv_and, iscalar_hcast_u32_bv]
      rfl
    unfold Page21EncodingValid
    rw [hEncodedBv]
    refine ⟨by omega, by omega, hBv.1, ?_⟩
    rw [hBv.2, hDelta]
    rfl

private theorem verify_strip_holes_loop_total_and_sound
    (holes : Slice (Std.U64 × Std.U64)) (sectionLen : Std.U64) :
    ∀ (remaining : Nat) (idx : Std.Usize) (ok1 : Bool) (prevEnd : Std.U64),
      holes.val.length - idx.val = remaining →
      ∃ res : Bool,
        verify_strip_holes_loop idx holes sectionLen ok1 prevEnd = ok res ∧
        (res = true ↔
          ok1 = true ∧
          (∀ i (hi : i < holes.val.length), idx.val ≤ i →
            (holes.val[i]'hi).1.val < (holes.val[i]'hi).2.val ∧
            (holes.val[i]'hi).2.val ≤ sectionLen.val) ∧
          (∀ (hi : idx.val < holes.val.length), prevEnd.val ≤ (holes.val[idx.val]'hi).1.val) ∧
          (∀ i j (hi : i < holes.val.length) (hj : j < holes.val.length),
            idx.val ≤ i → i < j → (holes.val[i]'hi).2.val ≤ (holes.val[j]'hj).1.val)) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx ok1 prevEnd hRem
    unfold verify_strip_holes_loop
    rw [loop]
    unfold verify_strip_holes_loop.body
    dsimp only
    rcases slice_get_cases holes idx with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      refine ⟨ok1, rfl, ?_⟩
      constructor
      · intro hOk
        exact ⟨hOk, fun i hi hGe => by omega, fun hi => by omega, fun i j hi hj hGe _ => by omega⟩
      · rintro ⟨hOk, _, _, _⟩
        exact hOk
  | succ prevRem ih =>
    intro idx ok1 prevEnd hRem
    have hIn : idx.val < holes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := holes.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    unfold verify_strip_holes_loop
    rw [loop]
    dsimp only
    rcases slice_get_cases holes idx with ⟨hInH, hGetH⟩ | ⟨hOutH, _⟩
    · generalize hHole : holes.val[idx.val]'hInH = holePair
      rcases holePair with ⟨start, holeEnd⟩
      set valid : Bool :=
        ((decide (prevEnd ≤ start) && decide (start < holeEnd)) && decide (holeEnd ≤ sectionLen))
      have hValidIff : valid = true ↔
          prevEnd.val ≤ start.val ∧ start.val < holeEnd.val ∧ holeEnd.val ≤ sectionLen.val := by
        simp only [valid, Bool.and_eq_true, decide_eq_true_eq, and_assoc]
        rfl
      have hBody :
          verify_strip_holes_loop.body holes sectionLen idx ok1 prevEnd =
            ok (ControlFlow.cont (UScalar.saturating_add idx 1#usize, ok1 && valid,
              if valid then holeEnd else prevEnd)) := by
        unfold verify_strip_holes_loop.body
        rw [hGetH, bind_ok, hHole]
        change Std.bind (if valid = true then ok holeEnd else ok prevEnd) (fun prev_end1 =>
          Std.bind (core.num.Usize.saturating_add idx 1#usize) (fun idx1 =>
            ok (ControlFlow.cont (idx1, ok1 && valid, prev_end1)))) = _
        cases valid
        · simp only [Bool.false_eq_true, ↓reduceIte, bind_ok, saturating_add_usize_eq]
        · simp only [↓reduceIte, bind_ok, saturating_add_usize_eq]
      rw [hBody, bind_ok]
      dsimp only
      obtain ⟨res, hResEq, hResSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) (ok1 && valid)
          (if valid then holeEnd else prevEnd) (by omega)
      refine ⟨res, hResEq, ?_⟩
      rw [hResSpec]
      constructor
      · rintro ⟨hAndTrue, hTailIn, hTailHead, hTailPair⟩
        rw [Bool.and_eq_true] at hAndTrue
        rcases hAndTrue with ⟨hOk1, hValidT⟩
        have ⟨hPrevLe, hStartLt, hEndLe⟩ := hValidIff.mp hValidT
        simp only [hValidT, ↓reduceIte] at hTailHead
        refine ⟨hOk1, ?_, ?_, ?_⟩
        · intro i hi hGe
          by_cases hEq : i = idx.val
          · subst hEq; rw [hHole]; exact ⟨hStartLt, hEndLe⟩
          · exact hTailIn i hi (by omega)
        · intro _; rw [hHole]; exact hPrevLe
        · intro i j hi hj hGe hLt
          by_cases hEq : i = idx.val
          · subst hEq
            rw [hHole]
            dsimp only
            have hSuccIn : idx.val + 1 < holes.val.length := by omega
            have hHoleEndLeNext : holeEnd.val ≤ (holes.val[idx.val + 1]'hSuccIn).1.val := by
              have h := hTailHead (by omega)
              simpa [hNextVal] using h
            by_cases hJ : j = idx.val + 1
            · subst hJ; exact hHoleEndLeNext
            · have hNextLt : (holes.val[idx.val + 1]'hSuccIn).1.val <
                  (holes.val[idx.val + 1]'hSuccIn).2.val :=
                (hTailIn (idx.val + 1) hSuccIn (by omega)).1
              have hNextToJ : (holes.val[idx.val + 1]'hSuccIn).2.val ≤ (holes.val[j]'hj).1.val :=
                hTailPair (idx.val + 1) j hSuccIn hj (by omega) (by omega)
              omega
          · exact hTailPair i j hi hj (by omega) hLt
      · rintro ⟨hOk1, hAllIn, hHead, hAllPair⟩
        have hCurIn := hAllIn idx.val hInH (Nat.le_refl _)
        have hCurPrev := hHead hInH
        rw [hHole] at hCurIn hCurPrev
        have hValidT : valid = true := hValidIff.mpr ⟨hCurPrev, hCurIn.1, hCurIn.2⟩
        refine ⟨by simp [hOk1, hValidT], ?_, ?_, ?_⟩
        · intro i hi hGe
          exact hAllIn i hi (by omega)
        · intro hiNext
          simp only [hValidT, ↓reduceIte]
          have hStep := hAllPair idx.val (UScalar.saturating_add idx 1#usize).val hInH hiNext
            (Nat.le_refl _) (by omega)
          rw [hHole] at hStep
          exact hStep
        · intro i j hi hj hGe hLt
          exact hAllPair i j hi hj (by omega) hLt
    · omega

/-- **Headline Build-Image Theorem 3**: `build_image.verify_strip_holes`
    returns `ok true` iff `holes` is a sequence of sorted, pairwise-disjoint,
    non-empty half-open intervals within `0..section_len`. -/
theorem verify_strip_holes_sound (holes : Slice (Std.U64 × Std.U64))
    (section_len : Std.U64) :
    buri_kernel.build_image.verify_strip_holes holes section_len = ok true ↔
      StripHolesValid holes section_len := by
  unfold buri_kernel.build_image.verify_strip_holes
  obtain ⟨res, hResEq, hResSpec⟩ :=
    verify_strip_holes_loop_total_and_sound holes section_len holes.val.length 0#usize true 0#u64
      (by simp)
  rw [hResEq]
  constructor
  · intro hOk
    have hResTrue : res = true := by
      have hOpt := congrArg Option.ofRustM hOk
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    obtain ⟨_, hIn, _, hPair⟩ := hResSpec.mp hResTrue
    exact ⟨fun i hi => hIn i hi (Nat.zero_le _), fun i j hi hj hLt => hPair i j hi hj (Nat.zero_le _) hLt⟩
  · rintro ⟨hIn, hPair⟩
    have hResTrue : res = true := hResSpec.mpr
      ⟨rfl, fun i hi _ => hIn i hi, fun _ => Nat.zero_le _, fun i j hi hj _ hLt => hPair i j hi hj hLt⟩
    rw [hResTrue]

end BuriKernel.Verification.BuildImage
