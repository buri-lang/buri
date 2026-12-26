import BuriKernel.Verification.AsmArm64Spec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's ARM64 Encoders and Allocator Size Classes

Every theorem below proves bit-exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.asm_arm64.*`):

1. `encode_mov_halfword_roundtrip`: `MOVZ`/`MOVK` puts the exact opcode in bits
   `23..31`, halfword index in bits `21..22`, 16-bit immediate in bits `5..20`,
   and `Rd` in bits `0..4`.
2. `encode_add_imm_roundtrip` & `encode_sub_imm_roundtrip`: `ADD`/`SUB`
   immediate puts the exact opcode in bits `22..31`, `imm12` in bits `10..21`,
   `Rn` in bits `5..9`, and `Rd` in bits `0..4`.
3. `encode_and_ones_roundtrip`: logical-immediate `AND` puts `AND_X_IMM` in bits
   `22..31`, `immr = (64 - lowBit) & 63` in bits `16..21`, `imms = ones - 1` in
   bits `10..15`, `Rn` in bits `5..9`, and `Rd` in bits `0..4`.
4. `encode_ldur_below_roundtrip`: `LDUR` puts `LDUR_X` in bits `21..31`,
   two's-complement `-byteOffset` in bits `12..20`, `Rn` in bits `5..9`, and
   `Rt` in bits `0..4`.
5. `encode_str_uimm8_roundtrip` & `encode_ldr_uimm8_roundtrip`: scaled 8-byte
   `STR`/`LDR` puts exact opcode in bits `22..31`, `byteOffset / 8` in bits
   `10..21`, `Rn` in bits `5..9`, and `Rt` in bits `0..4`.
6. `patch_cond19_preserves_opcode_and_reg`: patching a 19-bit branch offset
   preserves bits `24..31` (opcode) and bits `0..4` (register/condition) and
   writes the exact low 19 bits of `deltaWords` into bits `5..23`.
7. `patch_uncond26_preserves_opcode`: patching a 26-bit branch offset preserves
   bits `26..31` (opcode) and writes the exact low 26 bits of `deltaWords` into
   bits `0..25`.
8. `allocator_size_class_out_of_range` & `allocator_size_class_sound`:
   **Headline Runtime Allocator Theorem** — every small request `1 ≤ n ≤ 4096`
   maps to a strictly minimal, 16-byte-aligned size class `< 28` (proving the
   in-bounds invariant of `cli/runtime/allocator.rs::SIZES[class]`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.asm_arm64

namespace BuriKernel.Verification.AsmArm64

/-! ## Shift Evaluation Helpers for `UScalar` -/

private theorem u32_eq_of_bv_eq {leftVal rightVal : Std.U32}
    (hBv : leftVal.bv = rightVal.bv) : leftVal = rightVal := by
  cases leftVal; cases rightVal; simp at hBv; subst hBv; rfl

private theorem u32_shl_i32_ok (value : Std.U32) (shiftAmt : Std.I32)
    (hNonNeg : 0 ≤ shiftAmt.val) (hLt : shiftAmt.toNat < 32) :
    (value <<< shiftAmt) = ok ⟨value.bv <<< shiftAmt.toNat⟩ := by
  change UScalar.shiftLeft_IScalar value shiftAmt = ok ⟨value.bv <<< shiftAmt.toNat⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  have hGe : shiftAmt.val ≥ 0 := hNonNeg
  have hLtInt : shiftAmt.val < 32 := by
    have hToNat : (shiftAmt.toNat : Int) = shiftAmt.val := Int.toNat_of_nonneg hNonNeg
    omega
  simp [hGe, hLtInt, BitVec.shiftLeft_eq]

private theorem u32_shr_i32_ok (value : Std.U32) (shiftAmt : Std.I32)
    (hNonNeg : 0 ≤ shiftAmt.val) (hLt : shiftAmt.toNat < 32) :
    (value >>> shiftAmt) = ok ⟨value.bv >>> shiftAmt.toNat⟩ := by
  change UScalar.shiftRight_IScalar value shiftAmt = ok ⟨value.bv >>> shiftAmt.toNat⟩
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have hGe : shiftAmt.val ≥ 0 := hNonNeg
  have hLtInt : shiftAmt.val < 32 := by
    have hToNat : (shiftAmt.toNat : Int) = shiftAmt.val := Int.toNat_of_nonneg hNonNeg
    omega
  simp [hGe, hLtInt, BitVec.ushiftRight_eq]

private theorem u32_shl_u32_ok (value shiftAmt : Std.U32)
    (hLt : shiftAmt.val < 32) :
    (value <<< shiftAmt) = ok ⟨value.bv <<< shiftAmt.val⟩ := by
  change UScalar.shiftLeft_UScalar value shiftAmt = ok ⟨value.bv <<< shiftAmt.val⟩
  unfold UScalar.shiftLeft_UScalar UScalar.shiftLeft
  simp [hLt, BitVec.shiftLeft_eq]

private theorem u32_shr_u32_ok (value shiftAmt : Std.U32)
    (hLt : shiftAmt.val < 32) :
    (value >>> shiftAmt) = ok ⟨value.bv >>> shiftAmt.val⟩ := by
  change UScalar.shiftRight_UScalar value shiftAmt = ok ⟨value.bv >>> shiftAmt.val⟩
  unfold UScalar.shiftRight_UScalar UScalar.shiftRight
  simp [hLt, BitVec.ushiftRight_eq]

/-! ## Pure `BitVec 32` Roundtrip Lemmas (Discharged by `bv_decide`) -/

private theorem bv_mov_halfword (opcodeBv destBits hwBits immBits : BitVec 32)
    (hOp : opcodeBv = 0xd2800000#32 ∨ opcodeBv = 0xf2800000#32)
    (hDest : destBits < 32#32) (hHw : hwBits < 4#32) (hImm : immBits < 65536#32) :
    let encoded :=
      ((opcodeBv ||| ((hwBits &&& 3#32) <<< 21)) ||| ((immBits &&& 65535#32) <<< 5)) |||
        (destBits &&& 31#32)
    (encoded &&& 0xff800000#32) = opcodeBv ∧
    arm64MovHw encoded = hwBits ∧
    arm64MovImm16 encoded = immBits ∧
    arm64Rd encoded = destBits := by
  dsimp only [arm64MovHw, arm64MovImm16, arm64Rd]
  rcases hOp with rfl | rfl <;> bv_decide

private theorem bv_add_sub_imm (opcodeBv destBits srcBits immBits : BitVec 32)
    (hOp : opcodeBv = 0x91000000#32 ∨ opcodeBv = 0xd1000000#32)
    (hDest : destBits < 32#32) (hSrc : srcBits < 32#32) (hImm : immBits < 4096#32) :
    let encoded :=
      ((opcodeBv ||| ((immBits &&& 4095#32) <<< 10)) ||| ((srcBits &&& 31#32) <<< 5)) |||
        (destBits &&& 31#32)
    (encoded &&& 0xffc00000#32) = opcodeBv ∧
    arm64Imm12 encoded = immBits ∧
    arm64Rn encoded = srcBits ∧
    arm64Rd encoded = destBits := by
  dsimp only [arm64Imm12, arm64Rn, arm64Rd]
  rcases hOp with rfl | rfl <;> bv_decide

private theorem bv_and_ones (destBits srcBits lowBits onesBits : BitVec 32)
    (hDest : destBits < 32#32) (hSrc : srcBits < 32#32)
    (hLow : lowBits < 64#32) (hOnesLo : 1#32 ≤ onesBits) (hOnesHi : onesBits < 64#32) :
    let immr := (64#32 - lowBits) &&& 63#32
    let imms := (onesBits - 1#32) &&& 63#32
    let encoded :=
      (((0x92400000#32 ||| (immr <<< 16)) ||| (imms <<< 10)) ||| ((srcBits &&& 31#32) <<< 5)) |||
        (destBits &&& 31#32)
    (encoded &&& 0xffc00000#32) = 0x92400000#32 ∧
    arm64AndImmr encoded = ((64#32 - lowBits) &&& 63#32) ∧
    arm64AndImms encoded = onesBits - 1#32 ∧
    arm64Rn encoded = srcBits ∧
    arm64Rd encoded = destBits := by
  dsimp only [arm64AndImmr, arm64AndImms, arm64Rn, arm64Rd]
  bv_decide

private theorem bv_ldur_below (targetBits baseBits offBits : BitVec 32)
    (hTarget : targetBits < 32#32) (hBase : baseBits < 32#32) (hOff : offBits < 256#32) :
    let imm9 := (0#32 - offBits) &&& 511#32
    let encoded :=
      ((0xf8400000#32 ||| (imm9 <<< 12)) ||| ((baseBits &&& 31#32) <<< 5)) |||
        (targetBits &&& 31#32)
    (encoded &&& 0xffe00c00#32) = 0xf8400000#32 ∧
    arm64LdurImm9 encoded = ((0#32 - offBits) &&& 511#32) ∧
    arm64Rn encoded = baseBits ∧
    arm64Rd encoded = targetBits := by
  dsimp only [arm64LdurImm9, arm64Rn, arm64Rd]
  bv_decide

private theorem bv_str_ldr_uimm8 (opcodeBv targetBits baseBits offBits : BitVec 32)
    (hOp : opcodeBv = 0xf9000000#32 ∨ opcodeBv = 0xf9400000#32)
    (hTarget : targetBits < 32#32) (hBase : baseBits < 32#32) (hOff : offBits < 32768#32) :
    let encoded :=
      ((opcodeBv ||| (((offBits >>> 3) &&& 4095#32) <<< 10)) ||| ((baseBits &&& 31#32) <<< 5)) |||
        (targetBits &&& 31#32)
    (encoded &&& 0xffc00000#32) = opcodeBv ∧
    arm64Imm12 encoded = (offBits >>> 3) ∧
    arm64Rn encoded = baseBits ∧
    arm64Rd encoded = targetBits := by
  dsimp only [arm64Imm12, arm64Rn, arm64Rd]
  rcases hOp with rfl | rfl <;> bv_decide

private theorem bv_patch_cond19 (wordBits deltaBits : BitVec 32) :
    let patched := (wordBits &&& ~~~(524287#32 <<< 5)) ||| ((deltaBits &&& 524287#32) <<< 5)
    (patched &&& 0xff000000#32) = (wordBits &&& 0xff000000#32) ∧
    arm64Rd patched = arm64Rd wordBits ∧
    arm64Cond19 patched = (deltaBits &&& 524287#32) := by
  dsimp only [arm64Rd, arm64Cond19]
  bv_decide

private theorem bv_patch_uncond26 (wordBits deltaBits : BitVec 32) :
    let patched := (wordBits &&& ~~~67108863#32) ||| (deltaBits &&& 67108863#32)
    (patched &&& 0xfc000000#32) = (wordBits &&& 0xfc000000#32) ∧
    arm64Uncond26 patched = (deltaBits &&& 67108863#32) := by
  dsimp only [arm64Uncond26]
  bv_decide

/-! ## Section 1: ARM64 Bitfield Encoder Roundtrip Proofs -/

/-- `encode_mov_halfword` writes the exact `MOVZ`/`MOVK` opcode, 2-bit halfword
    shift index, 16-bit immediate, and 5-bit destination register with zero
    bitfield overlap. -/
theorem encode_mov_halfword_roundtrip
    (isMovk : Bool) (destReg halfwordIdx imm16 : Std.U32)
    (destValid : destReg.bv < 32#32)
    (hwValid : halfwordIdx.bv < 4#32)
    (immValid : imm16.bv < 65536#32) :
    ∃ encodedWord : Std.U32,
      encode_mov_halfword isMovk destReg halfwordIdx imm16 = ok encodedWord ∧
      (encodedWord.bv &&& 0xff800000#32) =
        (if isMovk then MOVK_X.bv else MOVZ_X.bv) ∧
      arm64MovHw encodedWord.bv = halfwordIdx.bv ∧
      arm64MovImm16 encodedWord.bv = imm16.bv ∧
      arm64Rd encodedWord.bv = destReg.bv := by
  let opcodeBv : BitVec 32 := if isMovk then 0xf2800000#32 else 0xd2800000#32
  have hOpChoice : opcodeBv = 0xd2800000#32 ∨ opcodeBv = 0xf2800000#32 := by
    cases isMovk <;> simp [opcodeBv]
  have hOpEq : opcodeBv = (if isMovk then MOVK_X.bv else MOVZ_X.bv) := by
    cases isMovk <;> simp [opcodeBv, MOVK_X, MOVZ_X]
  have hBv := bv_mov_halfword opcodeBv destReg.bv halfwordIdx.bv imm16.bv
    hOpChoice destValid hwValid immValid
  let resultBv : BitVec 32 :=
    ((opcodeBv ||| ((halfwordIdx.bv &&& 3#32) <<< 21)) |||
      ((imm16.bv &&& 65535#32) <<< 5)) ||| (destReg.bv &&& 31#32)
  refine ⟨⟨resultBv⟩, ?_, by rw [← hOpEq]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
  unfold encode_mov_halfword
  cases isMovk
  · simp only [Bool.false_eq_true, ↓reduceIte, bind_ok, lift]
    rw [u32_shl_i32_ok _ 21#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
    simp only [bind_ok]
    apply congrArg ok
    apply u32_eq_of_bv_eq
    simp only [resultBv, opcodeBv, MOVZ_X]
    rfl
  · simp only [↓reduceIte, bind_ok, lift]
    rw [u32_shl_i32_ok _ 21#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
    simp only [bind_ok]
    apply congrArg ok
    apply u32_eq_of_bv_eq
    simp only [resultBv, opcodeBv, MOVK_X]
    rfl

/-- `encode_add_imm` places `ADD_X_IMM`, `imm12`, `Rn`, and `Rd` in their exact
    disjoint bit ranges. -/
theorem encode_add_imm_roundtrip
    (destReg sourceReg imm12 : Std.U32)
    (destValid : destReg.bv < 32#32)
    (sourceValid : sourceReg.bv < 32#32)
    (immValid : imm12.bv < 4096#32) :
    ∃ encodedWord : Std.U32,
      encode_add_imm destReg sourceReg imm12 = ok encodedWord ∧
      (encodedWord.bv &&& 0xffc00000#32) = ADD_X_IMM.bv ∧
      arm64Imm12 encodedWord.bv = imm12.bv ∧
      arm64Rn encodedWord.bv = sourceReg.bv ∧
      arm64Rd encodedWord.bv = destReg.bv := by
  have hBv := bv_add_sub_imm 0x91000000#32 destReg.bv sourceReg.bv imm12.bv
    (Or.inl rfl) destValid sourceValid immValid
  let resultBv : BitVec 32 :=
    ((0x91000000#32 ||| ((imm12.bv &&& 4095#32) <<< 10)) |||
      ((sourceReg.bv &&& 31#32) <<< 5)) ||| (destReg.bv &&& 31#32)
  have hAddOp : (0x91000000#32 : BitVec 32) = ADD_X_IMM.bv := by
    unfold ADD_X_IMM; decide
  refine ⟨⟨resultBv⟩, ?_, by rw [← hAddOp]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
  unfold encode_add_imm
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [resultBv, ADD_X_IMM]
  rfl

/-- `encode_sub_imm` places `SUB_X_IMM`, `imm12`, `Rn`, and `Rd` in their exact
    disjoint bit ranges. -/
theorem encode_sub_imm_roundtrip
    (destReg sourceReg imm12 : Std.U32)
    (destValid : destReg.bv < 32#32)
    (sourceValid : sourceReg.bv < 32#32)
    (immValid : imm12.bv < 4096#32) :
    ∃ encodedWord : Std.U32,
      encode_sub_imm destReg sourceReg imm12 = ok encodedWord ∧
      (encodedWord.bv &&& 0xffc00000#32) = SUB_X_IMM.bv ∧
      arm64Imm12 encodedWord.bv = imm12.bv ∧
      arm64Rn encodedWord.bv = sourceReg.bv ∧
      arm64Rd encodedWord.bv = destReg.bv := by
  have hBv := bv_add_sub_imm 0xd1000000#32 destReg.bv sourceReg.bv imm12.bv
    (Or.inr rfl) destValid sourceValid immValid
  let resultBv : BitVec 32 :=
    ((0xd1000000#32 ||| ((imm12.bv &&& 4095#32) <<< 10)) |||
      ((sourceReg.bv &&& 31#32) <<< 5)) ||| (destReg.bv &&& 31#32)
  have hSubOp : (0xd1000000#32 : BitVec 32) = SUB_X_IMM.bv := by
    unfold SUB_X_IMM; decide
  refine ⟨⟨resultBv⟩, ?_, by rw [← hSubOp]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
  unfold encode_sub_imm
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [resultBv, SUB_X_IMM]
  rfl

/-- `encode_and_ones` places `AND_X_IMM`, `immr`, `imms`, `Rn`, and `Rd` in
    their exact disjoint bit ranges. -/
theorem encode_and_ones_roundtrip
    (destReg sourceReg lowBit runLength : Std.U32)
    (destValid : destReg.bv < 32#32)
    (sourceValid : sourceReg.bv < 32#32)
    (lowValid : lowBit.bv < 64#32)
    (onesPos : 1#32 ≤ runLength.bv)
    (onesValid : runLength.bv < 64#32) :
    ∃ encodedWord : Std.U32,
      encode_and_ones destReg sourceReg lowBit runLength = ok encodedWord ∧
      (encodedWord.bv &&& 0xffc00000#32) = AND_X_IMM.bv ∧
      arm64AndImmr encodedWord.bv = ((64#32 - lowBit.bv) &&& 63#32) ∧
      arm64AndImms encodedWord.bv = runLength.bv - 1#32 ∧
      arm64Rn encodedWord.bv = sourceReg.bv ∧
      arm64Rd encodedWord.bv = destReg.bv := by
  have hBv := bv_and_ones destReg.bv sourceReg.bv lowBit.bv runLength.bv
    destValid sourceValid lowValid onesPos onesValid
  let immrBv : BitVec 32 := (64#32 - lowBit.bv) &&& 63#32
  let immsBv : BitVec 32 := (runLength.bv - 1#32) &&& 63#32
  let resultBv : BitVec 32 :=
    (((0x92400000#32 ||| (immrBv <<< 16)) ||| (immsBv <<< 10)) |||
      ((sourceReg.bv &&& 31#32) <<< 5)) ||| (destReg.bv &&& 31#32)
  have hAndOp : (0x92400000#32 : BitVec 32) = AND_X_IMM.bv := by
    unfold AND_X_IMM; decide
  refine ⟨⟨resultBv⟩, ?_, by rw [← hAndOp]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2.1, hBv.2.2.2.2⟩
  unfold encode_and_ones core.num.U32.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u32
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 16#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [resultBv, immrBv, immsBv, AND_X_IMM]
  rfl

/-- `encode_ldur_below` places `LDUR_X`, 9-bit two's-complement negative offset,
    `Rn`, and `Rt` in their exact disjoint bit ranges. -/
theorem encode_ldur_below_roundtrip
    (targetReg baseReg byteOffset : Std.U32)
    (targetValid : targetReg.bv < 32#32)
    (baseValid : baseReg.bv < 32#32)
    (offsetValid : byteOffset.bv < 256#32) :
    ∃ encodedWord : Std.U32,
      encode_ldur_below targetReg baseReg byteOffset = ok encodedWord ∧
      (encodedWord.bv &&& 0xffe00c00#32) = LDUR_X.bv ∧
      arm64LdurImm9 encodedWord.bv = ((0#32 - byteOffset.bv) &&& 511#32) ∧
      arm64Rn encodedWord.bv = baseReg.bv ∧
      arm64Rd encodedWord.bv = targetReg.bv := by
  have hBv := bv_ldur_below targetReg.bv baseReg.bv byteOffset.bv
    targetValid baseValid offsetValid
  let imm9Bv : BitVec 32 := (0#32 - byteOffset.bv) &&& 511#32
  let resultBv : BitVec 32 :=
    ((0xf8400000#32 ||| (imm9Bv <<< 12)) ||| ((baseReg.bv &&& 31#32) <<< 5)) |||
      (targetReg.bv &&& 31#32)
  have hLdurOp : (0xf8400000#32 : BitVec 32) = LDUR_X.bv := by
    unfold LDUR_X; decide
  refine ⟨⟨resultBv⟩, ?_, by rw [← hLdurOp]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
  unfold encode_ldur_below core.num.U32.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u32
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 12#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [resultBv, imm9Bv, LDUR_X]
  rfl

/-- `encode_str_uimm8` places `STR_X_UIMM`, `byteOffset / 8`, `Rn`, and `Rt` in
    their exact disjoint bit ranges. -/
theorem encode_str_uimm8_roundtrip
    (targetReg baseReg byteOffset : Std.U32)
    (targetValid : targetReg.bv < 32#32)
    (baseValid : baseReg.bv < 32#32)
    (offsetValid : byteOffset.bv < 32768#32) :
    ∃ encodedWord : Std.U32,
      encode_str_uimm8 targetReg baseReg byteOffset = ok encodedWord ∧
      (encodedWord.bv &&& 0xffc00000#32) = STR_X_UIMM.bv ∧
      arm64Imm12 encodedWord.bv = (byteOffset.bv >>> 3) ∧
      arm64Rn encodedWord.bv = baseReg.bv ∧
      arm64Rd encodedWord.bv = targetReg.bv := by
  have hBv := bv_str_ldr_uimm8 0xf9000000#32 targetReg.bv baseReg.bv byteOffset.bv
    (Or.inl rfl) targetValid baseValid offsetValid
  let resultBv : BitVec 32 :=
    ((0xf9000000#32 ||| (((byteOffset.bv >>> 3) &&& 4095#32) <<< 10)) |||
      ((baseReg.bv &&& 31#32) <<< 5)) ||| (targetReg.bv &&& 31#32)
  have hStrOp : (0xf9000000#32 : BitVec 32) = STR_X_UIMM.bv := by
    unfold STR_X_UIMM; decide
  refine ⟨⟨resultBv⟩, ?_, by rw [← hStrOp]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
  unfold encode_str_uimm8
  rw [u32_shr_i32_ok _ 3#i32 (by decide) (by decide)]
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [resultBv, STR_X_UIMM]
  rfl

/-- `encode_ldr_uimm8` places `LDR_X_UIMM`, `byteOffset / 8`, `Rn`, and `Rt` in
    their exact disjoint bit ranges. -/
theorem encode_ldr_uimm8_roundtrip
    (targetReg baseReg byteOffset : Std.U32)
    (targetValid : targetReg.bv < 32#32)
    (baseValid : baseReg.bv < 32#32)
    (offsetValid : byteOffset.bv < 32768#32) :
    ∃ encodedWord : Std.U32,
      encode_ldr_uimm8 targetReg baseReg byteOffset = ok encodedWord ∧
      (encodedWord.bv &&& 0xffc00000#32) = LDR_X_UIMM.bv ∧
      arm64Imm12 encodedWord.bv = (byteOffset.bv >>> 3) ∧
      arm64Rn encodedWord.bv = baseReg.bv ∧
      arm64Rd encodedWord.bv = targetReg.bv := by
  have hBv := bv_str_ldr_uimm8 0xf9400000#32 targetReg.bv baseReg.bv byteOffset.bv
    (Or.inr rfl) targetValid baseValid offsetValid
  let resultBv : BitVec 32 :=
    ((0xf9400000#32 ||| (((byteOffset.bv >>> 3) &&& 4095#32) <<< 10)) |||
      ((baseReg.bv &&& 31#32) <<< 5)) ||| (targetReg.bv &&& 31#32)
  have hLdrOp : (0xf9400000#32 : BitVec 32) = LDR_X_UIMM.bv := by
    unfold LDR_X_UIMM; decide
  refine ⟨⟨resultBv⟩, ?_, by rw [← hLdrOp]; exact hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
  unfold encode_ldr_uimm8
  rw [u32_shr_i32_ok _ 3#i32 (by decide) (by decide)]
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
  simp only [bind_ok]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [resultBv, LDR_X_UIMM]
  rfl

/-! ## Section 2: ARM64 Branch-Displacement Patching Proofs -/

/-- `patch_cond19` preserves both the opcode (bits `24..31`) and the
    register/condition field (bits `0..4`) of ANY 32-bit instruction word while
    writing the exact low 19 bits of `deltaWords` into bits `5..23`. -/
theorem patch_cond19_preserves_opcode_and_reg
    (instrWord : Std.U32) (deltaWords : Std.I64) :
    ∃ patchedWord : Std.U32,
      patch_cond19 instrWord deltaWords = ok patchedWord ∧
      (patchedWord.bv &&& 0xff000000#32) = (instrWord.bv &&& 0xff000000#32) ∧
      arm64Rd patchedWord.bv = arm64Rd instrWord.bv ∧
      arm64Cond19 patchedWord.bv =
        (u32Bv (IScalar.hcast .U32 deltaWords) &&& 524287#32) := by
  let deltaLow : BitVec 32 := u32Bv (IScalar.hcast .U32 deltaWords)
  have hBv := bv_patch_cond19 instrWord.bv deltaLow
  let resultBv : BitVec 32 :=
    (instrWord.bv &&& ~~~(524287#32 <<< 5)) ||| ((deltaLow &&& 524287#32) <<< 5)
  refine ⟨⟨resultBv⟩, ?_, hBv.1, hBv.2.1, hBv.2.2⟩
  unfold patch_cond19
  rw [u32_shl_i32_ok 524287#u32 5#i32 (by decide) (by decide)]
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  rfl

/-- `patch_uncond26` preserves the 6-bit opcode (bits `26..31`) of ANY 32-bit
    instruction word while writing the exact low 26 bits of `deltaWords` into
    bits `0..25`. -/
theorem patch_uncond26_preserves_opcode
    (instrWord : Std.U32) (deltaWords : Std.I64) :
    ∃ patchedWord : Std.U32,
      patch_uncond26 instrWord deltaWords = ok patchedWord ∧
      (patchedWord.bv &&& 0xfc000000#32) = (instrWord.bv &&& 0xfc000000#32) ∧
      arm64Uncond26 patchedWord.bv =
        (u32Bv (IScalar.hcast .U32 deltaWords) &&& 67108863#32) := by
  let deltaLow : BitVec 32 := u32Bv (IScalar.hcast .U32 deltaWords)
  have hBv := bv_patch_uncond26 instrWord.bv deltaLow
  let resultBv : BitVec 32 :=
    (instrWord.bv &&& ~~~67108863#32) ||| (deltaLow &&& 67108863#32)
  refine ⟨⟨resultBv⟩, ?_, hBv.1, hBv.2⟩
  unfold patch_uncond26
  simp only [bind_ok, lift]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  rfl

/-! ## Section 3: Runtime Allocator Size-Class Soundness -/

/-- Requests of `0` bytes or above `4096` bytes are routed to the system
    allocator (`None`), never indexing `SIZES[28]`. -/
theorem allocator_size_class_out_of_range
    (requestedBytes : Std.U32)
    (outOfRange : requestedBytes = 0#u32 ∨ 4096 < requestedBytes.val) :
    allocator_size_class requestedBytes = ok core.option.Option.None := by
  unfold allocator_size_class
  rcases outOfRange with hZero | hLarge
  · subst hZero
    simp
  · have hNotZero : requestedBytes ≠ 0#u32 := by
      intro hEq; subst hEq; simp at hLarge
    have hGtMax : requestedBytes > ALLOC_MAX_SMALL := by
      simpa [ALLOC_MAX_SMALL, UScalar.lt_equiv] using hLarge
    simp [hNotZero, hGtMax]

/-- Pure bitvector mirror of `allocator_class_size` for `bv_decide`. -/
private def classSizeBv (classBits : BitVec 32) : BitVec 32 :=
  if classBits < 8#32 then
    (classBits + 1#32) * 16#32
  else
    let offsetIdx := classBits - 8#32
    let exponent := 7#32 + (offsetIdx >>> 2)
    (1#32 <<< exponent) + (((offsetIdx &&& 3#32) + 1#32) <<< (exponent - 2#32))

private theorem bv_class_size_exp_bounds (classBits : BitVec 32)
    (hGe8 : ¬ (classBits < 8#32)) (hLt28 : classBits < 28#32) :
    (7#32 + ((classBits - 8#32) >>> 2)) < 32#32 ∧
    ((7#32 + ((classBits - 8#32) >>> 2)) - 2#32) < 32#32 := by
  bv_decide

private theorem allocator_class_size_eval (classIndex : Std.U32) (inBounds : classIndex.val < 28) :
    allocator_class_size classIndex = ok ⟨classSizeBv classIndex.bv⟩ := by
  unfold allocator_class_size classSizeBv
  by_cases hLin : classIndex < 8#u32
  · have hLinBv : classIndex.bv < 8#32 := by
      simpa [BitVec.lt_def, UScalar.lt_equiv] using hLin
    simp only [hLin, hLinBv, ↓reduceIte, ALLOC_STEP,
      core.num.U32.wrapping_add, rust_primitives.arithmetic.wrapping_add_u32,
      core.num.U32.wrapping_mul, rust_primitives.arithmetic.wrapping_mul_u32,
      bind_ok]
    rfl
  · have hLinBv : ¬ (classIndex.bv < 8#32) := by
      intro hLt; exact hLin (by simpa [BitVec.lt_def, UScalar.lt_equiv] using hLt)
    have hLt28Bv : classIndex.bv < 28#32 := by
      change classIndex.val < 28
      exact inBounds
    have ⟨hExpLtBv, hExpSubLtBv⟩ := bv_class_size_exp_bounds classIndex.bv hLinBv hLt28Bv
    have hExpLt : (7#32 + ((classIndex.bv - 8#32) >>> 2)).toNat < 32 := by
      simpa [BitVec.lt_def] using hExpLtBv
    have hExpSubLt : ((7#32 + ((classIndex.bv - 8#32) >>> 2)) - 2#32).toNat < 32 := by
      simpa [BitVec.lt_def] using hExpSubLtBv
    simp only [hLin, hLinBv, ↓reduceIte,
      core.num.U32.wrapping_sub, rust_primitives.arithmetic.wrapping_sub_u32,
      core.num.U32.wrapping_add, rust_primitives.arithmetic.wrapping_add_u32,
      bind_ok, lift]
    rw [u32_shr_i32_ok _ 2#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shl_u32_ok 1#u32
      (U32.wrapping_add 7#u32 ⟨(classIndex.wrapping_sub 8#u32).bv >>> (2#i32).toNat⟩) hExpLt]
    simp only [bind_ok]
    rw [u32_shl_u32_ok
      (U32.wrapping_add (classIndex.wrapping_sub 8#u32 &&& 3#u32) 1#u32)
      ((U32.wrapping_add 7#u32 ⟨(classIndex.wrapping_sub 8#u32).bv >>> (2#i32).toNat⟩).wrapping_sub 2#u32)
      hExpSubLt]
    simp only [bind_ok]
    apply congrArg ok
    apply u32_eq_of_bv_eq
    rfl

private theorem bv_linear_class_sound (reqBits : BitVec 32)
    (hLo : 1#32 ≤ reqBits) (hHi : reqBits ≤ 128#32) :
    let classBits := (reqBits - 1#32) >>> 4
    classBits < 8#32 ∧
    reqBits ≤ classSizeBv classBits ∧
    classSizeBv classBits % 16#32 = 0#32 ∧
    (classBits = 0#32 ∨ (classSizeBv (classBits - 1#32) < reqBits ∧ (classBits - 1#32) < 28#32)) := by
  dsimp only [classSizeBv]
  bv_decide

private theorem bv_log_class_sound (reqBits expBits : BitVec 32)
    (hLo : 129#32 ≤ reqBits) (hHi : reqBits ≤ 4096#32)
    (hExpLo : 7#32 ≤ expBits) (hExpHi : expBits ≤ 11#32)
    (hPowLo : (1#32 <<< expBits) ≤ (reqBits - 1#32))
    (hPowHi : (reqBits - 1#32) < (1#32 <<< (expBits + 1#32))) :
    let subBits := ((reqBits - 1#32) >>> (expBits - 2#32)) &&& 3#32
    let classBits := (8#32 + ((expBits - 7#32) <<< 2)) + subBits
    (expBits - 2#32) < 32#32 ∧
    classBits < 28#32 ∧
    reqBits ≤ classSizeBv classBits ∧
    classSizeBv classBits % 16#32 = 0#32 ∧
    classSizeBv (classBits - 1#32) < reqBits ∧
    (classBits - 1#32) < 28#32 := by
  dsimp only [classSizeBv]
  bv_decide

private theorem leading_zeros_range_for_128_to_4095
    (minusOne : BitVec 32)
    (inRange : 128 ≤ minusOne.toNat ∧ minusOne.toNat < 4096) :
    let lzBv : BitVec 32 := BitVec.ofNat 32 (BitVec.leadingZeros minusOne)
    let exponent : BitVec 32 := 31#32 - lzBv
    7#32 ≤ exponent ∧ exponent ≤ 11#32 ∧
    (1#32 <<< exponent) ≤ minusOne ∧
    minusOne < (1#32 <<< (exponent + 1#32)) := by
  intro lzBv exponent
  have hNeZero : minusOne ≠ 0#32 := by
    intro hEq; rw [hEq] at inRange; simp at inRange
  have hLogGe : 7 ≤ Nat.log 2 minusOne.toNat :=
    Nat.le_log_of_pow_le (by decide) (by omega)
  have hLogLt : Nat.log 2 minusOne.toNat < 12 :=
    Nat.log_lt_of_lt_pow (by omega) (by omega)
  have hLzEq : BitVec.leadingZeros minusOne = 31 - Nat.log 2 minusOne.toNat := by
    unfold BitVec.leadingZeros
    simp [hNeZero]
    omega
  have hExpToNat : exponent.toNat = Nat.log 2 minusOne.toNat := by
    dsimp only [exponent, lzBv]
    rw [hLzEq]
    rw [BitVec.toNat_sub_of_le]
    · simp only [BitVec.toNat_ofNat]
      have hMod : (31 - Nat.log 2 minusOne.toNat) % 2 ^ 32 = 31 - Nat.log 2 minusOne.toNat := by
        omega
      rw [hMod]
      omega
    · change (BitVec.ofNat 32 (31 - Nat.log 2 minusOne.toNat)).toNat ≤ 31
      simp only [BitVec.toNat_ofNat]
      omega
  have hPowLoNat : 2 ^ exponent.toNat ≤ minusOne.toNat := by
    rw [hExpToNat]
    exact Nat.pow_log_le_self 2 (by omega)
  have hPowHiNat : minusOne.toNat < 2 ^ (exponent.toNat + 1) := by
    rw [hExpToNat]
    exact Nat.lt_pow_succ_log_self (by decide) minusOne.toNat
  have hShLo : (1#32 <<< exponent).toNat = 2 ^ exponent.toNat := by
    change (1#32 <<< exponent.toNat).toNat = 2 ^ exponent.toNat
    rw [BitVec.toNat_shiftLeft]
    have hPowLt : 2 ^ exponent.toNat < 2 ^ 32 :=
      Nat.pow_lt_pow_right (by decide) (by omega)
    simpa [Nat.shiftLeft_eq] using Nat.mod_eq_of_lt hPowLt
  have hExpSuccToNat : (exponent + 1#32).toNat = exponent.toNat + 1 := by
    rw [BitVec.toNat_add]
    have hLt : exponent.toNat + 1 < 2 ^ 32 := by omega
    simpa using Nat.mod_eq_of_lt hLt
  have hShHi : (1#32 <<< (exponent + 1#32)).toNat = 2 ^ (exponent.toNat + 1) := by
    change (1#32 <<< (exponent + 1#32).toNat).toNat = 2 ^ (exponent.toNat + 1)
    rw [hExpSuccToNat, BitVec.toNat_shiftLeft]
    have hPowLt : 2 ^ (exponent.toNat + 1) < 2 ^ 32 :=
      Nat.pow_lt_pow_right (by decide) (by omega)
    simpa [Nat.shiftLeft_eq] using Nat.mod_eq_of_lt hPowLt
  refine ⟨?_, ?_, ?_, ?_⟩
  · change 7 ≤ exponent.toNat; omega
  · change exponent.toNat ≤ 11; omega
  · change (1#32 <<< exponent).toNat ≤ minusOne.toNat; omega
  · change minusOne.toNat < (1#32 <<< (exponent + 1#32)).toNat; omega

/-- **Headline Runtime Allocator Theorem**: Every small allocation size
    `1 ≤ requestedBytes ≤ 4096` maps to an in-bounds size class `< 28` whose
    block size is 16-byte aligned, at least `requestedBytes`, and strictly
    minimal (the preceding size class is strictly smaller than `requestedBytes`). -/
theorem allocator_size_class_sound
    (requestedBytes : Std.U32)
    (inSmallRange : 1 ≤ requestedBytes.val ∧ requestedBytes.val ≤ 4096) :
    ∃ (classIndex blockSize : Std.U32),
      allocator_size_class requestedBytes = ok (core.option.Option.Some classIndex) ∧
      allocator_class_size classIndex = ok blockSize ∧
      AllocatorSizeClassValid requestedBytes classIndex blockSize ∧
      (classIndex = 0#u32 ∨
        ∃ prevSize : Std.U32,
          allocator_class_size ⟨classIndex.bv - 1#32⟩ = ok prevSize ∧
          prevSize.val < requestedBytes.val) := by
  have hNotZero : requestedBytes ≠ 0#u32 := by
    intro hEq; subst hEq; simp at inSmallRange
  have hNotGtMax : ¬ (requestedBytes > ALLOC_MAX_SMALL) := by
    intro hGt
    have hGtNat : 4096 < requestedBytes.val := by
      simpa [ALLOC_MAX_SMALL, UScalar.lt_equiv] using hGt
    omega
  by_cases hLinear : requestedBytes <= ALLOC_LINEAR
  · have hLe128 : requestedBytes.val ≤ 128 := by
      simpa [ALLOC_LINEAR, UScalar.le_equiv] using hLinear
    have hReqLo : 1#32 ≤ requestedBytes.bv := by
      change 1 ≤ requestedBytes.val; exact inSmallRange.1
    have hReqHi : requestedBytes.bv ≤ 128#32 := by
      change requestedBytes.val ≤ 128; exact hLe128
    have hProps := bv_linear_class_sound requestedBytes.bv hReqLo hReqHi
    let classBits : BitVec 32 := (requestedBytes.bv - 1#32) >>> 4
    let classIndex : Std.U32 := ⟨classBits⟩
    have hClassLt8 : classIndex.val < 8 := hProps.1
    have hClassEq : allocator_size_class requestedBytes = ok (core.option.Option.Some classIndex) := by
      unfold allocator_size_class
      simp only [hNotZero, ↓reduceIte, hNotGtMax, hLinear,
        core.num.U32.wrapping_sub, rust_primitives.arithmetic.wrapping_sub_u32, bind_ok]
      rw [u32_shr_i32_ok _ 4#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rfl
    have hSizeEq := allocator_class_size_eval classIndex (by omega)
    let blockSize : Std.U32 := ⟨classSizeBv classIndex.bv⟩
    refine ⟨classIndex, blockSize, hClassEq, hSizeEq, ?_, ?_⟩
    · refine ⟨by omega, hProps.2.1, ?_⟩
      change (classSizeBv classBits).toNat % 16 = 0
      have hMod := congrArg BitVec.toNat hProps.2.2.1
      simpa [BitVec.toNat_umod] using hMod
    · rcases hProps.2.2.2 with hZeroBv | ⟨hPrevLt, hPrevInBounds⟩
      · left; exact u32_eq_of_bv_eq hZeroBv
      · right
        have hPrevClassLt : (⟨classIndex.bv - 1#32⟩ : Std.U32).val < 28 := hPrevInBounds
        refine ⟨⟨classSizeBv (classIndex.bv - 1#32)⟩,
          allocator_class_size_eval ⟨classIndex.bv - 1#32⟩ hPrevClassLt, hPrevLt⟩
  · have hGt128 : 128 < requestedBytes.val := by
      have : ¬ (requestedBytes.val ≤ 128) := by
        simpa [ALLOC_LINEAR, UScalar.le_equiv] using hLinear
      omega
    have hReqGe : 129#32 ≤ requestedBytes.bv := by
      change 129 ≤ requestedBytes.val; omega
    have hReqLe : requestedBytes.bv ≤ 4096#32 := by
      change requestedBytes.val ≤ 4096; exact inSmallRange.2
    let minusOne : BitVec 32 := requestedBytes.bv - 1#32
    have hMinusOneRange : 128 ≤ minusOne.toNat ∧ minusOne.toNat < 4096 := by
      have hSub : minusOne.toNat = requestedBytes.val - 1 := by
        change (requestedBytes.bv - 1#32).toNat = requestedBytes.val - 1
        rw [BitVec.toNat_sub_of_le]
        · rfl
        · change 1 ≤ requestedBytes.val; omega
      omega
    have hLzProps := leading_zeros_range_for_128_to_4095 minusOne hMinusOneRange
    let lzBv : BitVec 32 := BitVec.ofNat 32 (BitVec.leadingZeros minusOne)
    let exponentBv : BitVec 32 := 31#32 - lzBv
    have hProps := bv_log_class_sound requestedBytes.bv exponentBv
      hReqGe hReqLe hLzProps.1 hLzProps.2.1 hLzProps.2.2.1 hLzProps.2.2.2
    let subBv : BitVec 32 := (minusOne >>> (exponentBv - 2#32)) &&& 3#32
    let classBits : BitVec 32 := (8#32 + ((exponentBv - 7#32) <<< 2)) + subBv
    let classIndex : Std.U32 := ⟨classBits⟩
    have hExpSubLt : (exponentBv - 2#32).toNat < 32 := hProps.1
    have hClassEq : allocator_size_class requestedBytes = ok (core.option.Option.Some classIndex) := by
      unfold allocator_size_class
      simp only [hNotZero, ↓reduceIte, hNotGtMax, hLinear,
        core.num.U32.wrapping_sub, rust_primitives.arithmetic.wrapping_sub_u32,
        core.num.U32.wrapping_add, rust_primitives.arithmetic.wrapping_add_u32,
        core.num.U32.leading_zeros, rust_primitives.arithmetic.leading_zeros_u32,
        bind_ok, lift]
      have hShR :
          (requestedBytes.wrapping_sub 1#u32 >>>
            (U32.wrapping_sub 31#u32
              (Std.core.num.U32.leading_zeros (requestedBytes.wrapping_sub 1#u32))).wrapping_sub 2#u32) =
          ok ⟨minusOne >>> (exponentBv - 2#32)⟩ := by
        have hEq := u32_shr_u32_ok (requestedBytes.wrapping_sub 1#u32)
          ((U32.wrapping_sub 31#u32
            (Std.core.num.U32.leading_zeros (requestedBytes.wrapping_sub 1#u32))).wrapping_sub 2#u32)
          hExpSubLt
        exact hEq
      rw [hShR]
      simp only [bind_ok]
      rw [u32_shl_i32_ok _ 2#i32 (by decide) (by decide)]
      simp only [bind_ok]
      apply congrArg ok
      apply congrArg core.option.Option.Some
      apply u32_eq_of_bv_eq
      rfl
    have hClassLt28 : classIndex.val < 28 := hProps.2.1
    have hPrevLt28 : (⟨classIndex.bv - 1#32⟩ : Std.U32).val < 28 := hProps.2.2.2.2.2
    refine ⟨classIndex, ⟨classSizeBv classIndex.bv⟩, hClassEq,
      allocator_class_size_eval classIndex hClassLt28, ?_, ?_⟩
    · refine ⟨hClassLt28, hProps.2.2.1, ?_⟩
      change (classSizeBv classBits).toNat % 16 = 0
      have hMod := congrArg BitVec.toNat hProps.2.2.2.1
      rw [BitVec.toNat_umod] at hMod
      exact hMod
    · right
      refine ⟨⟨classSizeBv (classIndex.bv - 1#32)⟩,
        allocator_class_size_eval ⟨classIndex.bv - 1#32⟩ hPrevLt28, hProps.2.2.2.2.1⟩

end BuriKernel.Verification.AsmArm64
