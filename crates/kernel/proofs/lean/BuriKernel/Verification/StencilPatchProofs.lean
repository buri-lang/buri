import BuriKernel.Verification.StencilPatchSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Stencil Bitfield Patchers

Every theorem below verifies the **Hax-extracted production Rust code** in
`buri_kernel.stencil_patch`:
1. `lo12_word_preserves_opcode_and_recovers_offset`:
   - `scale = 0`: returns `word` unchanged (no division-by-zero panic).
   - `scale > 0`, `offset % scale = 0`, `offset / scale < 4096`: preserves
     opcode bits `22..31` and register bits `0..9`, and recovers `imm12 = offset / scale`.
   - `scale > 0`, `offset % scale ≠ 0`, `offset < 256`: clears bit 24 (`ldur`/`stur`),
     preserves bits `25..31`, `22..23`, and `0..9`, and recovers `imm9 = offset`.
2. `patch_arm64_movz_preserves_opcode`: `patch_arm64_movz_imm16` sets
   `ARM64_MOVZ_X` in bits `21..31`, writes `imm16` into bits `5..20`, and
   preserves `Rd` in bits `0..4`.
3. `patch_arm64_movk_hi16_preserves_opcode`: `patch_arm64_movk_hi16` sets
   `ARM64_MOVK_X_LSL16` in bits `21..31`, writes `imm16` into bits `5..20`, and
   preserves `Rd` in bits `0..4`.
4. `patch_arm64_add_lo12_preserves_opcode_and_recovers_offset`: preserves
   opcode bits `22..31` and register bits `0..9`, and recovers `imm12 = offset`.
5. `patch_x86_rel32_at_sound`: enforces signed 32-bit range on `target - (at + 4)`
   and recovers the exact signed displacement.
6. `patch_x86_imm64_at_recovers_reg_and_imm32`: recovers the exact 4-bit `rd`
   and 32-bit immediate across all 3 x86-64 7-byte encoding shapes.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.stencil_patch

namespace BuriKernel.Verification.StencilPatch

/-! ## Scalar Helpers -/

private theorem u8_eq_of_bv_eq {a b : Std.U8} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem u32_eq_of_bv_eq {a b : Std.U32} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem i64_mk_val (bv : BitVec 64) : (⟨bv⟩ : Std.I64).val = bv.toInt := rfl

private theorem u8_mk_val (bv : BitVec 8) : (⟨bv⟩ : Std.U8).val = bv.toNat := rfl

private theorem i64_cast_i32_hcast_u32_bv (x : Std.I64) :
    U32.bv (IScalar.hcast .U32 (IScalar.cast .I32 x)) = x.bv.truncate 32 := by
  change (x.bv.signExtend 32).signExtend 32 = x.bv.truncate 32
  bv_decide

private theorem u32_cast_u8_bv (x : Std.U32) :
    U8.bv (UScalar.cast .U8 x) = x.bv.truncate 8 := by
  change BitVec.setWidth 8 x.bv = x.bv.truncate 8
  bv_decide

private theorem u8_shl_i32_ok (v : Std.U8) (s : Std.I32)
    (hGe : 0 ≤ s.val) (hLt : s.toNat < 8) :
    (v <<< s) = ok ⟨v.bv <<< s.toNat⟩ := by
  change UScalar.shiftLeft_IScalar v s = ok ⟨v.bv <<< s.toNat⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  have hLtInt : s.val < 8 := by
    have hToNat : (s.toNat : Int) = s.val := Int.toNat_of_nonneg hGe
    omega
  simp [hGe, hLtInt, BitVec.shiftLeft_eq]

private theorem u8_shr_i32_ok (v : Std.U8) (s : Std.I32)
    (hGe : 0 ≤ s.val) (hLt : s.toNat < 8) :
    (v >>> s) = ok ⟨v.bv >>> s.toNat⟩ := by
  change UScalar.shiftRight_IScalar v s = ok ⟨v.bv >>> s.toNat⟩
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have hLtInt : s.val < 8 := by
    have hToNat : (s.toNat : Int) = s.val := Int.toNat_of_nonneg hGe
    omega
  simp [hGe, hLtInt, BitVec.ushiftRight_eq]

private theorem u32_shl_i32_ok (v : Std.U32) (s : Std.I32)
    (hGe : 0 ≤ s.val) (hLt : s.toNat < 32) :
    (v <<< s) = ok ⟨v.bv <<< s.toNat⟩ := by
  change UScalar.shiftLeft_IScalar v s = ok ⟨v.bv <<< s.toNat⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  have hLtInt : s.val < 32 := by
    have hToNat : (s.toNat : Int) = s.val := Int.toNat_of_nonneg hGe
    omega
  simp [hGe, hLtInt, BitVec.shiftLeft_eq]

private theorem u32_shr_i32_ok (v : Std.U32) (s : Std.I32)
    (hGe : 0 ≤ s.val) (hLt : s.toNat < 32) :
    (v >>> s) = ok ⟨v.bv >>> s.toNat⟩ := by
  change UScalar.shiftRight_IScalar v s = ok ⟨v.bv >>> s.toNat⟩
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have hLtInt : s.val < 32 := by
    have hToNat : (s.toNat : Int) = s.val := Int.toNat_of_nonneg hGe
    omega
  simp [hGe, hLtInt, BitVec.ushiftRight_eq]

private theorem u32_rem_ok (a b : Std.U32) (hNe : b.bv ≠ 0#32) :
    (a % b) = ok ⟨a.bv % b.bv⟩ := by
  change UScalar.rem a b = ok ⟨a.bv % b.bv⟩
  unfold UScalar.rem
  have hValNe : b.val ≠ 0 := by
    intro h0
    apply hNe
    apply BitVec.eq_of_toNat_eq
    simpa using h0
  simp [hValNe]

private theorem u32_div_ok (a b : Std.U32) (hNe : b.bv ≠ 0#32) :
    (a / b) = ok ⟨a.bv / b.bv⟩ := by
  change UScalar.div a b = ok ⟨a.bv / b.bv⟩
  unfold UScalar.div
  simp [hNe]

/-! ## Pure Bitvector Lemmas (`bv_decide`) -/

private theorem bv_lo12_scaled (word scaled : BitVec 32) (hBound : scaled < 4096#32) :
    let patched := (word &&& ~~~(4095#32 <<< 10)) ||| ((scaled &&& 4095#32) <<< 10)
    (patched &&& 0xffc003ff#32) = (word &&& 0xffc003ff#32) ∧
    patchImm12 patched = scaled := by
  dsimp only [patchImm12]
  bv_decide

private theorem bv_lo12_unscaled (word offset : BitVec 32) (hBound : offset < 256#32) :
    let patched := (word &&& ~~~((1#32 <<< 24) ||| (4095#32 <<< 10))) |||
                   ((offset &&& 511#32) <<< 12)
    (patched &&& 0xfe000000#32) = (word &&& 0xfe000000#32) ∧
    (patched &&& 0x01000000#32) = 0#32 ∧
    (patched &&& 0x00c003ff#32) = (word &&& 0x00c003ff#32) ∧
    patchImm9 patched = offset := by
  dsimp only [patchImm9]
  bv_decide

private theorem bv_patch_movz_movk (op word imm16 : BitVec 32)
    (hOp : op = 0xd2800000#32 ∨ op = 0xf2a00000#32)
    (hImm : imm16 < 65536#32) :
    let patched := (op ||| ((imm16 &&& 65535#32) <<< 5)) ||| (word &&& 31#32)
    (patched &&& 0xffe00000#32) = op ∧
    patchMovImm16 patched = imm16 ∧
    patchRd patched = patchRd word := by
  dsimp only [patchMovImm16, patchRd]
  rcases hOp with rfl | rfl <;> bv_decide

private theorem bv_x86_rel32_roundtrip (delta : BitVec 64)
    (hLo : BitVec.sle (-2147483648#64) delta)
    (hHi : BitVec.sle delta 2147483647#64) :
    (delta.truncate 32).signExtend 64 = delta := by
  bv_decide

private theorem bv_x86_imm64_low (rex modrm : BitVec 8) (imm32 : BitVec 32) :
    let rd := ((rex &&& 4#8) <<< 1) ||| ((modrm >>> 3) &&& 7#8)
    let b0 := (imm32 &&& 255#32).truncate 8
    let b1 := ((imm32 >>> 8) &&& 255#32).truncate 8
    let b2 := ((imm32 >>> 16) &&& 255#32).truncate 8
    let b3 := ((imm32 >>> 24) &&& 255#32).truncate 8
    let rexOut := 72#8 ||| ((rd >>> 3) &&& 1#8)
    let modrmOut := 192#8 ||| (rd &&& 7#8)
    (rexOut &&& 0xfe#8) = 0x48#8 ∧
    (modrmOut &&& 0xf8#8) = 0xc0#8 ∧
    (((rexOut &&& 1#8) <<< 3) ||| (modrmOut &&& 7#8)) = rd ∧
    decodeLeU32 b0 b1 b2 b3 = imm32 := by
  dsimp only [decodeLeU32]
  bv_decide

private theorem bv_x86_imm64_high_ext (rex modrm : BitVec 8) (imm32 : BitVec 32)
    (hRdHi : ¬ (((((rex &&& 4#8) <<< 1) ||| ((modrm >>> 3) &&& 7#8))) < 8#8)) :
    let rd := ((rex &&& 4#8) <<< 1) ||| ((modrm >>> 3) &&& 7#8)
    let b0 := (imm32 &&& 255#32).truncate 8
    let b1 := ((imm32 >>> 8) &&& 255#32).truncate 8
    let b2 := ((imm32 >>> 16) &&& 255#32).truncate 8
    let b3 := ((imm32 >>> 24) &&& 255#32).truncate 8
    let opOut := 184#8 ||| (rd &&& 7#8)
    (opOut &&& 0xf8#8) = 0xb8#8 ∧
    (8#8 ||| (opOut &&& 7#8)) = rd ∧
    decodeLeU32 b0 b1 b2 b3 = imm32 := by
  dsimp only [decodeLeU32]
  bv_decide

private theorem bv_x86_imm64_high_low (rex modrm : BitVec 8) (imm32 : BitVec 32)
    (hRdLo : ((((rex &&& 4#8) <<< 1) ||| ((modrm >>> 3) &&& 7#8))) < 8#8) :
    let rd := ((rex &&& 4#8) <<< 1) ||| ((modrm >>> 3) &&& 7#8)
    let b0 := (imm32 &&& 255#32).truncate 8
    let b1 := ((imm32 >>> 8) &&& 255#32).truncate 8
    let b2 := ((imm32 >>> 16) &&& 255#32).truncate 8
    let b3 := ((imm32 >>> 24) &&& 255#32).truncate 8
    let opOut := 184#8 ||| (rd &&& 7#8)
    (opOut &&& 0xf8#8) = 0xb8#8 ∧
    (opOut &&& 7#8) = rd ∧
    decodeLeU32 b0 b1 b2 b3 = imm32 := by
  dsimp only [decodeLeU32]
  bv_decide

/-! ## Section 1: `lo12_word` and `patch_arm64_add_lo12` Soundness -/

/-- `lo12_word` safely handles `scale = 0`, preserves opcode & register bits
    while recovering `offset / scale` in the scaled `imm12` arm, and clears bit
    24 while recovering `offset` in the unscaled `ldur`/`stur` `imm9` arm. -/
theorem lo12_word_preserves_opcode_and_recovers_offset
    (word offset scale : Std.U32) :
    (scale = 0#u32 → lo12_word word offset scale = ok word) ∧
    (scale ≠ 0#u32 → offset.bv % scale.bv = 0#32 → (offset.bv / scale.bv) < 4096#32 →
      ∃ patched : Std.U32,
        lo12_word word offset scale = ok patched ∧
        (patched.bv &&& 0xffc003ff#32) = (word.bv &&& 0xffc003ff#32) ∧
        patchImm12 patched.bv = offset.bv / scale.bv) ∧
    (scale ≠ 0#u32 → offset.bv % scale.bv ≠ 0#32 → offset.bv < 256#32 →
      ∃ patched : Std.U32,
        lo12_word word offset scale = ok patched ∧
        (patched.bv &&& 0xfe000000#32) = (word.bv &&& 0xfe000000#32) ∧
        (patched.bv &&& 0x01000000#32) = 0#32 ∧
        (patched.bv &&& 0x00c003ff#32) = (word.bv &&& 0x00c003ff#32) ∧
        patchImm9 patched.bv = offset.bv) := by
  refine ⟨?_, ?_, ?_⟩
  · intro hZero
    subst hZero
    unfold lo12_word
    simp
  · intro hNe hRem hDivBound
    have hBvNe : scale.bv ≠ 0#32 := by
      intro h0
      exact hNe (u32_eq_of_bv_eq h0)
    have hBv := bv_lo12_scaled word.bv (offset.bv / scale.bv) hDivBound
    let result : Std.U32 :=
      ⟨(word.bv &&& ~~~(4095#32 <<< 10)) ||| (((offset.bv / scale.bv) &&& 4095#32) <<< 10)⟩
    refine ⟨result, ?_, hBv.1, hBv.2⟩
    unfold lo12_word
    simp only [hNe, ↓reduceIte]
    rw [u32_rem_ok offset scale hBvNe]
    simp only [bind_ok]
    have hRemEq : (⟨offset.bv % scale.bv⟩ : Std.U32) = 0#u32 := u32_eq_of_bv_eq hRem
    simp only [hRemEq, ↓reduceIte]
    rw [u32_div_ok offset scale hBvNe]
    simp only [bind_ok, lift]
    rw [u32_shl_i32_ok 4095#u32 10#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
    simp only [bind_ok]
    apply congrArg ok
    apply u32_eq_of_bv_eq
    rfl
  · intro hNe hRemNe hOffBound
    have hBvNe : scale.bv ≠ 0#32 := by
      intro h0
      exact hNe (u32_eq_of_bv_eq h0)
    have hBv := bv_lo12_unscaled word.bv offset.bv hOffBound
    let result : Std.U32 :=
      ⟨(word.bv &&& ~~~((1#32 <<< 24) ||| (4095#32 <<< 10))) ||| ((offset.bv &&& 511#32) <<< 12)⟩
    refine ⟨result, ?_, hBv.1, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
    unfold lo12_word
    simp only [hNe, ↓reduceIte]
    rw [u32_rem_ok offset scale hBvNe]
    simp only [bind_ok]
    have hRemScalarNe : (⟨offset.bv % scale.bv⟩ : Std.U32) ≠ 0#u32 := by
      intro hEq
      apply hRemNe
      exact congrArg UScalar.bv hEq
    simp only [hRemScalarNe, ↓reduceIte, lift, bind_ok]
    rw [u32_shl_i32_ok 1#u32 24#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shl_i32_ok 4095#u32 10#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shl_i32_ok _ 12#i32 (by decide) (by decide)]
    simp only [bind_ok]
    apply congrArg ok
    apply u32_eq_of_bv_eq
    rfl

/-- `patch_arm64_add_lo12` preserves opcode bits `22..31` and register bits
    `0..9` while recovering `offset` from `imm12`. -/
theorem patch_arm64_add_lo12_preserves_opcode_and_recovers_offset
    (word offset : Std.U32) (hBound : offset.bv < 4096#32) :
    ∃ patched : Std.U32,
      patch_arm64_add_lo12 word offset = ok patched ∧
      (patched.bv &&& 0xffc003ff#32) = (word.bv &&& 0xffc003ff#32) ∧
      patchImm12 patched.bv = offset.bv := by
  have hBv := bv_lo12_scaled word.bv offset.bv hBound
  let result : Std.U32 :=
    ⟨(word.bv &&& ~~~(4095#32 <<< 10)) ||| ((offset.bv &&& 4095#32) <<< 10)⟩
  refine ⟨result, ?_, hBv.1, hBv.2⟩
  unfold patch_arm64_add_lo12
  rw [u32_shl_i32_ok 4095#u32 10#i32 (by decide) (by decide)]
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 10#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  rfl

/-! ## Section 2: `patch_arm64_movz_imm16` & `patch_arm64_movk_hi16` Soundness -/

/-- `patch_arm64_movz_imm16` sets `ARM64_MOVZ_X` in bits `21..31`, writes
    `imm16` cleanly into bits `5..20`, and preserves `Rd` in bits `0..4`. -/
theorem patch_arm64_movz_preserves_opcode
    (word imm16 : Std.U32) (hImm : imm16.bv < 65536#32) :
    ∃ patched : Std.U32,
      patch_arm64_movz_imm16 word imm16 = ok patched ∧
      (patched.bv &&& 0xffe00000#32) = ARM64_MOVZ_X.bv ∧
      patchMovImm16 patched.bv = imm16.bv ∧
      patchRd patched.bv = patchRd word.bv := by
  have hOpEq : (0xd2800000#32 : BitVec 32) = ARM64_MOVZ_X.bv := by
    unfold ARM64_MOVZ_X; decide
  have hBv := bv_patch_movz_movk 0xd2800000#32 word.bv imm16.bv (Or.inl rfl) hImm
  let result : Std.U32 :=
    ⟨(0xd2800000#32 ||| ((imm16.bv &&& 65535#32) <<< 5)) ||| (word.bv &&& 31#32)⟩
  refine ⟨result, ?_, by rw [← hOpEq]; exact hBv.1, hBv.2.1, hBv.2.2⟩
  unfold patch_arm64_movz_imm16
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [result, ARM64_MOVZ_X]
  rfl

/-- `patch_arm64_movk_hi16` sets `ARM64_MOVK_X_LSL16` in bits `21..31`, writes
    `imm16` cleanly into bits `5..20`, and preserves `Rd` in bits `0..4`. -/
theorem patch_arm64_movk_hi16_preserves_opcode
    (word imm16 : Std.U32) (hImm : imm16.bv < 65536#32) :
    ∃ patched : Std.U32,
      patch_arm64_movk_hi16 word imm16 = ok patched ∧
      (patched.bv &&& 0xffe00000#32) = ARM64_MOVK_X_LSL16.bv ∧
      patchMovImm16 patched.bv = imm16.bv ∧
      patchRd patched.bv = patchRd word.bv := by
  have hOpEq : (0xf2a00000#32 : BitVec 32) = ARM64_MOVK_X_LSL16.bv := by
    unfold ARM64_MOVK_X_LSL16; decide
  have hBv := bv_patch_movz_movk 0xf2a00000#32 word.bv imm16.bv (Or.inr rfl) hImm
  let result : Std.U32 :=
    ⟨(0xf2a00000#32 ||| ((imm16.bv &&& 65535#32) <<< 5)) ||| (word.bv &&& 31#32)⟩
  refine ⟨result, ?_, by rw [← hOpEq]; exact hBv.1, hBv.2.1, hBv.2.2⟩
  unfold patch_arm64_movk_hi16
  simp only [bind_ok, lift]
  rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
  simp only [bind_ok]
  apply congrArg ok
  apply u32_eq_of_bv_eq
  simp only [result, ARM64_MOVK_X_LSL16]
  rfl

/-! ## Section 3: x86-64 `patch_x86_rel32_at` & `patch_x86_imm64_at` Soundness -/

/-- `patch_x86_rel32_at` checks signed 32-bit range on `target - (at + 4)` and
    recovers the exact signed displacement on sign-extension. -/
theorem patch_x86_rel32_at_sound (atAddr targetAddr : Std.U64) :
    let delta : BitVec 64 := targetAddr.bv - (atAddr.bv + 4#64)
    ((BitVec.sle (-2147483648#64) delta ∧ BitVec.sle delta 2147483647#64) →
      ∃ disp : Std.U32,
        patch_x86_rel32_at atAddr targetAddr = ok (core.option.Option.Some disp) ∧
        disp.bv.signExtend 64 = delta) ∧
    ((¬ BitVec.sle (-2147483648#64) delta ∨ ¬ BitVec.sle delta 2147483647#64) →
      patch_x86_rel32_at atAddr targetAddr = ok core.option.Option.None) := by
  intro delta
  let deltaScalar : Std.I64 := ⟨delta⟩
  constructor
  · intro ⟨hLo, hHi⟩
    have hNotLo : ¬ (deltaScalar < REL32_MIN) := by
      intro hLt
      have hLtInt : delta.toInt < -2147483648 := by
        simpa [deltaScalar, i64_mk_val, REL32_MIN, IScalar.lt_equiv] using hLt
      have hLeInt : (-2147483648 : Int) ≤ delta.toInt := by
        rw [BitVec.sle_eq_decide] at hLo; simpa using hLo
      omega
    have hNotHi : ¬ (deltaScalar > REL32_MAX) := by
      intro hGt
      have hGtInt : 2147483647 < delta.toInt := by
        simpa [deltaScalar, i64_mk_val, REL32_MAX, IScalar.lt_equiv] using hGt
      have hLeInt : delta.toInt ≤ 2147483647 := by
        rw [BitVec.sle_eq_decide] at hHi; simpa using hHi
      omega
    have hBv := bv_x86_rel32_roundtrip delta hLo hHi
    refine ⟨⟨delta.truncate 32⟩, ?_, hBv⟩
    unfold patch_x86_rel32_at
      core.num.U64.wrapping_add rust_primitives.arithmetic.wrapping_add_u64
      core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64
    simp only [bind_ok, lift]
    change (if (deltaScalar < REL32_MIN) || (deltaScalar > REL32_MAX)
      then ok core.option.Option.None
      else ok (core.option.Option.Some (IScalar.hcast .U32 (IScalar.cast .I32 deltaScalar)))) =
      ok (core.option.Option.Some ⟨delta.truncate 32⟩)
    simp only [hNotLo, hNotHi, decide_false, Bool.or_self, Bool.false_eq_true, ↓reduceIte]
    apply congrArg ok
    apply congrArg core.option.Option.Some
    apply u32_eq_of_bv_eq
    rw [i64_cast_i32_hcast_u32_bv]
  · intro hOut
    unfold patch_x86_rel32_at
      core.num.U64.wrapping_add rust_primitives.arithmetic.wrapping_add_u64
      core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64
    simp only [bind_ok, lift]
    change (if (deltaScalar < REL32_MIN) || (deltaScalar > REL32_MAX)
      then ok core.option.Option.None
      else _) = ok core.option.Option.None
    rcases hOut with hLo | hHi
    · have hLt : deltaScalar < REL32_MIN := by
        rw [BitVec.sle_eq_decide] at hLo
        simp only [decide_eq_true_eq, not_le] at hLo
        simpa [deltaScalar, i64_mk_val, REL32_MIN, IScalar.lt_equiv] using hLo
      simp [hLt]
    · have hGt : deltaScalar > REL32_MAX := by
        rw [BitVec.sle_eq_decide] at hHi
        simp only [decide_eq_true_eq, not_le] at hHi
        simpa [deltaScalar, i64_mk_val, REL32_MAX, IScalar.lt_equiv] using hHi
      simp [hGt]

/-- `patch_x86_imm64_at` emits an exact 7-byte immediate move sequence that
    preserves the 4-bit destination register `rd` and recovers `imm32` across
    all 3 encoding shapes (`imm32 < 2^31`, `imm32 ≥ 2^31` with `rd ≥ 8`, and
    `imm32 ≥ 2^31` with `rd < 8`). -/
theorem patch_x86_imm64_at_recovers_reg_and_imm32
    (rex modrm : Std.U8) (imm32 : Std.U32) :
    let rd : BitVec 8 := ((rex.bv &&& 4#8) <<< 1) ||| ((modrm.bv >>> 3) &&& 7#8)
    ∃ b0 b1 b2 b3 b4 b5 b6 : Std.U8,
      patch_x86_imm64_at rex modrm imm32 =
        ok (Array.make 7#usize [b0, b1, b2, b3, b4, b5, b6]) ∧
      ((imm32.bv < 0x80000000#32 →
          (b0.bv &&& 0xfe#8) = 0x48#8 ∧
          b1.bv = 0xc7#8 ∧
          (b2.bv &&& 0xf8#8) = 0xc0#8 ∧
          (((b0.bv &&& 1#8) <<< 3) ||| (b2.bv &&& 7#8)) = rd ∧
          decodeLeU32 b3.bv b4.bv b5.bv b6.bv = imm32.bv) ∧
       (¬ (imm32.bv < 0x80000000#32) → ¬ (rd < 8#8) →
          b0.bv = 0x41#8 ∧
          (b1.bv &&& 0xf8#8) = 0xb8#8 ∧
          (8#8 ||| (b1.bv &&& 7#8)) = rd ∧
          decodeLeU32 b2.bv b3.bv b4.bv b5.bv = imm32.bv ∧
          b6.bv = 0x90#8) ∧
       (¬ (imm32.bv < 0x80000000#32) → rd < 8#8 →
          (b0.bv &&& 0xf8#8) = 0xb8#8 ∧
          (b0.bv &&& 7#8) = rd ∧
          decodeLeU32 b1.bv b2.bv b3.bv b4.bv = imm32.bv ∧
          b5.bv = 0x66#8 ∧
          b6.bv = 0x90#8)) := by
  intro rd
  let ib0 : Std.U8 := ⟨(imm32.bv &&& 255#32).truncate 8⟩
  let ib1 : Std.U8 := ⟨((imm32.bv >>> 8) &&& 255#32).truncate 8⟩
  let ib2 : Std.U8 := ⟨((imm32.bv >>> 16) &&& 255#32).truncate 8⟩
  let ib3 : Std.U8 := ⟨((imm32.bv >>> 24) &&& 255#32).truncate 8⟩
  have hib0 : UScalar.cast .U8 (imm32 &&& 255#u32) = ib0 := by
    apply u8_eq_of_bv_eq; rw [u32_cast_u8_bv]; rfl
  have hib1 : UScalar.cast .U8 ((⟨imm32.bv >>> (8#i32).toNat⟩ : Std.U32) &&& 255#u32) = ib1 := by
    apply u8_eq_of_bv_eq; rw [u32_cast_u8_bv]; rfl
  have hib2 : UScalar.cast .U8 ((⟨imm32.bv >>> (16#i32).toNat⟩ : Std.U32) &&& 255#u32) = ib2 := by
    apply u8_eq_of_bv_eq; rw [u32_cast_u8_bv]; rfl
  have hib3 : UScalar.cast .U8 ((⟨imm32.bv >>> (24#i32).toNat⟩ : Std.U32) &&& 255#u32) = ib3 := by
    apply u8_eq_of_bv_eq; rw [u32_cast_u8_bv]; rfl
  by_cases hLow : imm32 < 2147483648#u32
  · have hLowBv : imm32.bv < 0x80000000#32 := by
      simpa [BitVec.lt_def, UScalar.lt_equiv] using hLow
    have hBv := bv_x86_imm64_low rex.bv modrm.bv imm32.bv
    let rexOut : Std.U8 := ⟨72#8 ||| ((rd >>> 3) &&& 1#8)⟩
    let modrmOut : Std.U8 := ⟨192#8 ||| (rd &&& 7#8)⟩
    refine ⟨rexOut, 199#u8, modrmOut, ib0, ib1, ib2, ib3, ?_, ?_, ?_, ?_⟩
    · unfold patch_x86_imm64_at
      simp only [bind_ok, lift]
      rw [u8_shl_i32_ok _ 1#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shr_i32_ok modrm 3#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u32_shr_i32_ok imm32 8#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u32_shr_i32_ok imm32 16#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u32_shr_i32_ok imm32 24#i32 (by decide) (by decide)]
      simp only [bind_ok, hLow, ↓reduceIte]
      rw [u8_shr_i32_ok _ 3#i32 (by decide) (by decide)]
      simp only [bind_ok, hib0, hib1, hib2, hib3]
      rfl
    · intro _
      exact ⟨hBv.1, rfl, hBv.2.1, hBv.2.2.1, hBv.2.2.2⟩
    · intro hNot; exact absurd hLowBv hNot
    · intro hNot; exact absurd hLowBv hNot
  · have hNotLowBv : ¬ (imm32.bv < 0x80000000#32) := by
      intro hLt; exact hLow (by simpa [BitVec.lt_def, UScalar.lt_equiv] using hLt)
    let rdScalar : Std.U8 := ⟨rd⟩
    let opOut : Std.U8 := ⟨184#8 ||| (rd &&& 7#8)⟩
    by_cases hRdGe8 : rdScalar >= 8#u8
    · have hRdNotLt8 : ¬ (rd < 8#8) := by
        intro hLt
        have hGeNat : 8 ≤ rd.toNat := by
          simpa [rdScalar, u8_mk_val, UScalar.le_equiv] using hRdGe8
        have hLtNat : rd.toNat < 8 := hLt
        omega
      have hBv := bv_x86_imm64_high_ext rex.bv modrm.bv imm32.bv hRdNotLt8
      refine ⟨65#u8, opOut, ib0, ib1, ib2, ib3, 144#u8, ?_, ?_, ?_, ?_⟩
      · unfold patch_x86_imm64_at
        simp only [bind_ok, lift]
        rw [u8_shl_i32_ok _ 1#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u8_shr_i32_ok modrm 3#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u32_shr_i32_ok imm32 8#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u32_shr_i32_ok imm32 16#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u32_shr_i32_ok imm32 24#i32 (by decide) (by decide)]
        simp only [bind_ok, hLow, ↓reduceIte, hib0, hib1, hib2, hib3]
        change (if rdScalar >= 8#u8 then _ else _) = _
        simp only [hRdGe8, ↓reduceIte]
        rfl
      · intro hLt; exact absurd hLt hNotLowBv
      · intro _ _; exact ⟨rfl, hBv.1, hBv.2.1, hBv.2.2, rfl⟩
      · intro _ hLt; exact absurd hLt hRdNotLt8
    · have hRdLt8 : rd < 8#8 := by
        have hNotGe : ¬ (8 ≤ rd.toNat) := by
          simpa [rdScalar, u8_mk_val, UScalar.le_equiv] using hRdGe8
        change rd.toNat < 8
        omega
      have hBv := bv_x86_imm64_high_low rex.bv modrm.bv imm32.bv hRdLt8
      refine ⟨opOut, ib0, ib1, ib2, ib3, 102#u8, 144#u8, ?_, ?_, ?_, ?_⟩
      · unfold patch_x86_imm64_at
        simp only [bind_ok, lift]
        rw [u8_shl_i32_ok _ 1#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u8_shr_i32_ok modrm 3#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u32_shr_i32_ok imm32 8#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u32_shr_i32_ok imm32 16#i32 (by decide) (by decide)]
        simp only [bind_ok]
        rw [u32_shr_i32_ok imm32 24#i32 (by decide) (by decide)]
        simp only [bind_ok, hLow, ↓reduceIte, hib0, hib1, hib2, hib3]
        change (if rdScalar >= 8#u8 then _ else _) = _
        simp only [hRdGe8, ↓reduceIte]
        rfl
      · intro hLt; exact absurd hLt hNotLowBv
      · intro _ hNot; exact absurd hRdLt8 hNot
      · intro _ _; exact ⟨hBv.1, hBv.2.1, hBv.2.2, rfl, rfl⟩

end BuriKernel.Verification.StencilPatch
