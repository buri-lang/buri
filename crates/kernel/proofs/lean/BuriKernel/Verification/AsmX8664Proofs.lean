import BuriKernel.Verification.AsmX8664Spec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's x86-64 & Checked ARM64 Encoders

Every theorem below verifies the **Hax-extracted production Rust code** in
`buri_kernel.asm_x86_64`:
1. `encode_rex_modrm_recovers_regs`: `encode_rex` + `encode_modrm_rr` invertibly
   recovers all 16 x86-64 GPRs (`0..15`, including `R8–R15` and `RSP`/`RBP`),
   preserves the `0x40` REX prefix, `REX.W`, `REX.X`, and `ModRM.mod = 11`.
2. `encode_rel32_roundtrip`: exact signed 32-bit little-endian roundtrip inside
   `[i32::MIN, i32::MAX]` and `None` outside.
3. `encode_arm64_bl_roundtrip`: `ARM64_BL` opcode preservation, 4-byte alignment
   and 26-bit range enforcement, and exact signed byte-displacement recovery.
4. `encode_arm64_cbz_cbnz_roundtrip`: `CBZ_X`/`CBNZ_X` opcode preservation,
   5-bit register preservation, 4-byte alignment and 19-bit range enforcement,
   and exact signed byte-displacement recovery.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.asm_x86_64

namespace BuriKernel.Verification.AsmX8664

/-! ## Scalar Shift, Cast & Equality Helpers -/

private theorem u8_eq_of_bv_eq {a b : Std.U8} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem u32_eq_of_bv_eq {a b : Std.U32} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem i64_eq_of_bv_eq {a b : Std.I64} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem i64_mk_val (bv : BitVec 64) : (⟨bv⟩ : Std.I64).val = bv.toInt := by
  rfl

private theorem i64_hcast_u32_bv (x : Std.I64) :
    U32.bv (IScalar.hcast .U32 x) = x.bv.truncate 32 := by
  change x.bv.signExtend 32 = x.bv.truncate 32
  bv_decide

private theorem i64_cast_i32_hcast_u32_bv (x : Std.I64) :
    U32.bv (IScalar.hcast .U32 (IScalar.cast .I32 x)) = x.bv.truncate 32 := by
  change (x.bv.signExtend 32).signExtend 32 = x.bv.truncate 32
  bv_decide

private theorem u32_cast_u8_bv (x : Std.U32) :
    U8.bv (UScalar.cast .U8 x) = x.bv.truncate 8 := by
  change BitVec.setWidth 8 x.bv = x.bv.truncate 8
  bv_decide

private theorem u8_cast_u32_bv (x : Std.U8) :
    U32.bv (UScalar.cast .U32 x) = x.bv.zeroExtend 32 := by
  change BitVec.setWidth 32 x.bv = x.bv.zeroExtend 32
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

private theorem i64_shr_i32_ok (v : Std.I64) (s : Std.I32)
    (hGe : 0 ≤ s.val) (hLt : s.toNat < 64) :
    (v >>> s) = ok ⟨v.bv.sshiftRight s.toNat⟩ := by
  change IScalar.shiftRight_IScalar v s = ok ⟨v.bv.sshiftRight s.toNat⟩
  unfold IScalar.shiftRight_IScalar IScalar.shiftRight
  have hLtInt : s.val < 64 := by
    have hToNat : (s.toNat : Int) = s.val := Int.toNat_of_nonneg hGe
    omega
  simp [hGe, hLtInt]

/-! ## Pure Bitvector Lemmas (`bv_decide`) -/

private theorem bv_rex_modrm_roundtrip (wBit r x b : BitVec 8)
    (hW : wBit = 0x08#8 ∨ wBit = 0x00#8)
    (hR : r < 16#8) (hX : x < 16#8) (hB : b < 16#8) :
    let rex := (((0x40#8 ||| wBit) ||| (((r >>> 3) &&& 1#8) <<< 2)) |||
                (((x >>> 3) &&& 1#8) <<< 1)) ||| ((b >>> 3) &&& 1#8)
    let modrm := (0xc0#8 ||| ((r &&& 7#8) <<< 3)) ||| (b &&& 7#8)
    x86RexPrefix rex = 0x40#8 ∧
    x86RexW rex = (wBit == 0x08#8) ∧
    x86RexX rex = ((x >>> 3) &&& 1#8) ∧
    x86ModrmMod modrm = 0xc0#8 ∧
    x86DecodeReg4 rex modrm = r ∧
    x86DecodeRm4 rex modrm = b := by
  dsimp only [x86RexPrefix, x86RexW, x86RexX, x86ModrmMod, x86DecodeReg4, x86DecodeRm4]
  rcases hW with rfl | rfl <;> bv_decide

private theorem bv_rel32_roundtrip (delta : BitVec 64)
    (hLo : BitVec.sle (-2147483648#64) delta)
    (hHi : BitVec.sle delta 2147483647#64) :
    let u32 : BitVec 32 := delta.truncate 32
    let b0 : BitVec 8 := (u32 &&& 255#32).truncate 8
    let b1 : BitVec 8 := ((u32 >>> 8) &&& 255#32).truncate 8
    let b2 : BitVec 8 := ((u32 >>> 16) &&& 255#32).truncate 8
    let b3 : BitVec 8 := ((u32 >>> 24) &&& 255#32).truncate 8
    decodeLeI32ToI64 b0 b1 b2 b3 = delta := by
  dsimp only [decodeLeI32ToI64]
  bv_decide

private theorem bv_arm64_bl_roundtrip (deltaBytes : BitVec 64)
    (hAlign : (deltaBytes &&& 3#64) = 0#64)
    (hLo : BitVec.sle (-33554432#64) (deltaBytes.sshiftRight 2))
    (hHi : BitVec.sle (deltaBytes.sshiftRight 2) 33554431#64) :
    let words := deltaBytes.sshiftRight 2
    let word : BitVec 32 := 0x94000000#32 ||| (words.truncate 32 &&& 0x03ffffff#32)
    (word &&& 0xfc000000#32) = 0x94000000#32 ∧
    arm64BlImm26Bytes word = deltaBytes := by
  dsimp only [arm64BlImm26Bytes]
  bv_decide

private theorem bv_arm64_cbz_cbnz_roundtrip (op : BitVec 32) (reg : BitVec 8)
    (deltaBytes : BitVec 64)
    (hOp : op = 0xb4000000#32 ∨ op = 0xb5000000#32)
    (hReg : reg < 32#8)
    (hAlign : (deltaBytes &&& 3#64) = 0#64)
    (hLo : BitVec.sle (-262144#64) (deltaBytes.sshiftRight 2))
    (hHi : BitVec.sle (deltaBytes.sshiftRight 2) 262143#64) :
    let words := deltaBytes.sshiftRight 2
    let word : BitVec 32 :=
      (op ||| ((words.truncate 32 &&& 0x7ffff#32) <<< 5)) ||| reg.zeroExtend 32
    (word &&& 0xff000000#32) = op ∧
    (word &&& 31#32) = reg.zeroExtend 32 ∧
    arm64CbzImm19Bytes word = deltaBytes := by
  dsimp only [arm64CbzImm19Bytes]
  rcases hOp with rfl | rfl <;> bv_decide

/-! ## Section 1: x86-64 REX + ModRM Invertibility -/

/-- `encode_rex` + `encode_modrm_rr` invertibly encodes and recovers any pair of
    4-bit x86-64 registers `reg`, `rm` (`0..15`, including `R8–R15`, `RSP`, and
    `RBP`), while preserving the `0x40` REX prefix, `REX.W`, `REX.X`, and
    `ModRM.mod = 11`. -/
theorem encode_rex_modrm_recovers_regs
    (w : Bool) (reg idx rm : Std.U8)
    (hReg : reg.bv < 16#8) (hIdx : idx.bv < 16#8) (hRm : rm.bv < 16#8) :
    ∃ rex modrm : Std.U8,
      encode_rex w reg idx rm = ok rex ∧
      encode_modrm_rr reg rm = ok modrm ∧
      x86RexPrefix rex.bv = 0x40#8 ∧
      x86RexW rex.bv = w ∧
      x86RexX rex.bv = ((idx.bv >>> 3) &&& 1#8) ∧
      x86ModrmMod modrm.bv = 0xc0#8 ∧
      x86DecodeReg4 rex.bv modrm.bv = reg.bv ∧
      x86DecodeRm4 rex.bv modrm.bv = rm.bv := by
  let wBit : BitVec 8 := if w then 0x08#8 else 0x00#8
  have hWChoice : wBit = 0x08#8 ∨ wBit = 0x00#8 := by
    cases w <;> simp [wBit]
  have hWEq : (wBit == 0x08#8) = w := by
    cases w <;> simp [wBit]
  have hBv := bv_rex_modrm_roundtrip wBit reg.bv idx.bv rm.bv hWChoice hReg hIdx hRm
  let rexBv : BitVec 8 :=
    (((0x40#8 ||| wBit) ||| (((reg.bv >>> 3) &&& 1#8) <<< 2)) |||
      (((idx.bv >>> 3) &&& 1#8) <<< 1)) ||| ((rm.bv >>> 3) &&& 1#8)
  let modrmBv : BitVec 8 := (0xc0#8 ||| ((reg.bv &&& 7#8) <<< 3)) ||| (rm.bv &&& 7#8)
  refine ⟨⟨rexBv⟩, ⟨modrmBv⟩, ?_, ?_, hBv.1, by rw [← hWEq]; exact hBv.2.1,
    hBv.2.2.1, hBv.2.2.2.1, hBv.2.2.2.2.1, hBv.2.2.2.2.2⟩
  · unfold encode_rex
    cases w
    · simp only [Bool.false_eq_true, ↓reduceIte, bind_ok]
      rw [u8_shr_i32_ok reg 3#i32 (by decide) (by decide)]
      simp only [bind_ok, lift]
      rw [u8_shl_i32_ok _ 2#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shr_i32_ok idx 3#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shl_i32_ok _ 1#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shr_i32_ok rm 3#i32 (by decide) (by decide)]
      simp only [bind_ok]
      apply congrArg ok
      apply u8_eq_of_bv_eq
      rfl
    · simp only [↓reduceIte, bind_ok]
      rw [u8_shr_i32_ok reg 3#i32 (by decide) (by decide)]
      simp only [bind_ok, lift]
      rw [u8_shl_i32_ok _ 2#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shr_i32_ok idx 3#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shl_i32_ok _ 1#i32 (by decide) (by decide)]
      simp only [bind_ok]
      rw [u8_shr_i32_ok rm 3#i32 (by decide) (by decide)]
      simp only [bind_ok]
      apply congrArg ok
      apply u8_eq_of_bv_eq
      rfl
  · unfold encode_modrm_rr
    simp only [bind_ok, lift]
    rw [u8_shl_i32_ok _ 3#i32 (by decide) (by decide)]
    simp only [bind_ok]
    apply congrArg ok
    apply u8_eq_of_bv_eq
    rfl

/-! ## Section 2: x86-64 `rel32` Little-Endian Roundtrip & Bounds -/

/-- `encode_rel32` succeeds iff `delta ∈ [i32::MIN, i32::MAX]`, and when it
    succeeds, decoding the 4 little-endian bytes as a signed 32-bit integer
    recovers `delta` exactly. -/
theorem encode_rel32_roundtrip (delta : Std.I64) :
    ((-2147483648 : Int) ≤ delta.val ∧ delta.val ≤ 2147483647 →
      ∃ b0 b1 b2 b3 : Std.U8,
        encode_rel32 delta =
          ok (core.option.Option.Some (Array.make 4#usize [b0, b1, b2, b3])) ∧
        decodeLeI32ToI64 b0.bv b1.bv b2.bv b3.bv = delta.bv) ∧
    ((delta.val < -2147483648 ∨ 2147483647 < delta.val) →
      encode_rel32 delta = ok core.option.Option.None) := by
  constructor
  · intro ⟨hLo, hHi⟩
    have hNotLo : ¬ (delta < REL32_MIN) := by
      intro hLt
      have hLtInt : delta.val < -2147483648 := by
        simpa [REL32_MIN, IScalar.lt_equiv] using hLt
      omega
    have hNotHi : ¬ (delta > REL32_MAX) := by
      intro hGt
      have hGtInt : 2147483647 < delta.val := by
        simpa [REL32_MAX, IScalar.lt_equiv] using hGt
      omega
    have hSleLo : BitVec.sle (-2147483648#64) delta.bv := by
      rw [BitVec.sle_eq_decide]
      simp only [decide_eq_true_eq]
      change (-2147483648 : Int) ≤ delta.val
      exact hLo
    have hSleHi : BitVec.sle delta.bv 2147483647#64 := by
      rw [BitVec.sle_eq_decide]
      simp only [decide_eq_true_eq]
      change delta.val ≤ 2147483647
      exact hHi
    have hBv := bv_rel32_roundtrip delta.bv hSleLo hSleHi
    let u32 : BitVec 32 := delta.bv.truncate 32
    let b0 : Std.U8 := ⟨(u32 &&& 255#32).truncate 8⟩
    let b1 : Std.U8 := ⟨((u32 >>> 8) &&& 255#32).truncate 8⟩
    let b2 : Std.U8 := ⟨((u32 >>> 16) &&& 255#32).truncate 8⟩
    let b3 : Std.U8 := ⟨((u32 >>> 24) &&& 255#32).truncate 8⟩
    refine ⟨b0, b1, b2, b3, ?_, hBv⟩
    unfold encode_rel32
    simp only [hNotLo, hNotHi, decide_false, Bool.or_self, Bool.false_eq_true, ↓reduceIte,
      bind_ok, lift]
    rw [u32_shr_i32_ok _ 8#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shr_i32_ok _ 16#i32 (by decide) (by decide)]
    simp only [bind_ok]
    rw [u32_shr_i32_ok _ 24#i32 (by decide) (by decide)]
    simp only [bind_ok]
    apply congrArg ok
    apply congrArg core.option.Option.Some
    let bits : Std.U32 := IScalar.hcast .U32 (IScalar.cast .I32 delta)
    have hBits : U32.bv bits = u32 := i64_cast_i32_hcast_u32_bv delta
    have hb0 : UScalar.cast .U8 (bits &&& 255#u32) = b0 := by
      apply u8_eq_of_bv_eq
      rw [u32_cast_u8_bv]
      change (U32.bv bits &&& 255#32).truncate 8 = b0.bv
      rw [hBits]
    have hb1 : UScalar.cast .U8 ((⟨bits.bv >>> (8#i32).toNat⟩ : Std.U32) &&& 255#u32) = b1 := by
      apply u8_eq_of_bv_eq
      rw [u32_cast_u8_bv]
      change ((U32.bv bits >>> (8#i32).toNat) &&& 255#32).truncate 8 = b1.bv
      rw [hBits]
      rfl
    have hb2 : UScalar.cast .U8 ((⟨bits.bv >>> (16#i32).toNat⟩ : Std.U32) &&& 255#u32) = b2 := by
      apply u8_eq_of_bv_eq
      rw [u32_cast_u8_bv]
      change ((U32.bv bits >>> (16#i32).toNat) &&& 255#32).truncate 8 = b2.bv
      rw [hBits]
      rfl
    have hb3 : UScalar.cast .U8 ((⟨bits.bv >>> (24#i32).toNat⟩ : Std.U32) &&& 255#u32) = b3 := by
      apply u8_eq_of_bv_eq
      rw [u32_cast_u8_bv]
      change ((U32.bv bits >>> (24#i32).toNat) &&& 255#32).truncate 8 = b3.bv
      rw [hBits]
      rfl
    change Array.make 4#usize
      [UScalar.cast .U8 (bits &&& 255#u32),
       UScalar.cast .U8 ((⟨bits.bv >>> (8#i32).toNat⟩ : Std.U32) &&& 255#u32),
       UScalar.cast .U8 ((⟨bits.bv >>> (16#i32).toNat⟩ : Std.U32) &&& 255#u32),
       UScalar.cast .U8 ((⟨bits.bv >>> (24#i32).toNat⟩ : Std.U32) &&& 255#u32)] =
      Array.make 4#usize [b0, b1, b2, b3]
    simp only [hb0, hb1, hb2, hb3]
  · intro hOut
    unfold encode_rel32
    rcases hOut with hLo | hHi
    · have hLt : delta < REL32_MIN := by
        simpa [REL32_MIN, IScalar.lt_equiv] using hLo
      simp [hLt]
    · have hGt : delta > REL32_MAX := by
        simpa [REL32_MAX, IScalar.lt_equiv] using hHi
      simp [hGt]

/-! ## Section 3: Checked ARM64 `BL` Encoder Roundtrip -/

/-- `encode_arm64_bl` enforces 4-byte alignment and signed 26-bit word range,
    preserves the `ARM64_BL` opcode in bits `26..31`, and invertibly encodes
    `deltaBytes`. -/
theorem encode_arm64_bl_roundtrip (deltaBytes : Std.I64) :
    let words : BitVec 64 := deltaBytes.bv.sshiftRight 2
    (((deltaBytes.bv &&& 3#64) = 0#64 ∧
      BitVec.sle (-33554432#64) words ∧
      BitVec.sle words 33554431#64) →
      ∃ word : Std.U32,
        encode_arm64_bl deltaBytes = ok (core.option.Option.Some word) ∧
        (word.bv &&& 0xfc000000#32) = ARM64_BL.bv ∧
        arm64BlImm26Bytes word.bv = deltaBytes.bv) ∧
    (((deltaBytes.bv &&& 3#64) ≠ 0#64 ∨
      ¬ BitVec.sle (-33554432#64) words ∨
      ¬ BitVec.sle words 33554431#64) →
      encode_arm64_bl deltaBytes = ok core.option.Option.None) := by
  intro words
  have hOpEq : (0x94000000#32 : BitVec 32) = ARM64_BL.bv := by
    unfold ARM64_BL; decide
  constructor
  · intro ⟨hAlign, hLo, hHi⟩
    have hBv := bv_arm64_bl_roundtrip deltaBytes.bv hAlign hLo hHi
    let wordsScalar : Std.I64 := ⟨words⟩
    have hMaskEq : (deltaBytes &&& 3#i64) = 0#i64 := by
      apply i64_eq_of_bv_eq
      exact hAlign
    have hNotLo : ¬ (wordsScalar < ARM64_IMM26_MIN) := by
      intro hLt
      have hLtInt : words.toInt < -33554432 := by
        simpa [wordsScalar, i64_mk_val, ARM64_IMM26_MIN, IScalar.lt_equiv] using hLt
      have hLeInt : (-33554432 : Int) ≤ words.toInt := by
        rw [BitVec.sle_eq_decide] at hLo
        simpa using hLo
      omega
    have hNotHi : ¬ (wordsScalar > ARM64_IMM26_MAX) := by
      intro hGt
      have hGtInt : 33554431 < words.toInt := by
        simpa [wordsScalar, i64_mk_val, ARM64_IMM26_MAX, IScalar.lt_equiv] using hGt
      have hLeInt : words.toInt ≤ 33554431 := by
        rw [BitVec.sle_eq_decide] at hHi
        simpa using hHi
      omega
    let resultWord : Std.U32 :=
      ⟨0x94000000#32 ||| (words.truncate 32 &&& 0x03ffffff#32)⟩
    refine ⟨resultWord, ?_, by rw [← hOpEq]; exact hBv.1, hBv.2⟩
    unfold encode_arm64_bl
    rw [i64_shr_i32_ok deltaBytes 2#i32 (by decide) (by decide)]
    simp only [bind_ok, lift]
    change (if (((deltaBytes &&& 3#i64) != 0#i64) || (wordsScalar < ARM64_IMM26_MIN)) ||
        (wordsScalar > ARM64_IMM26_MAX)
      then ok core.option.Option.None
      else ok (core.option.Option.Some (ARM64_BL ||| (IScalar.hcast .U32 wordsScalar &&& 67108863#u32)))) =
      ok (core.option.Option.Some resultWord)
    simp only [hMaskEq, bne_self_eq_false, hNotLo, hNotHi, decide_false, Bool.or_self,
      Bool.false_eq_true, ↓reduceIte]
    apply congrArg ok
    apply congrArg core.option.Option.Some
    apply u32_eq_of_bv_eq
    change ARM64_BL.bv ||| (U32.bv (IScalar.hcast .U32 wordsScalar) &&& 67108863#32) = resultWord.bv
    rw [i64_hcast_u32_bv]
    simp only [resultWord, wordsScalar, ARM64_BL]
    rfl
  · intro hBad
    unfold encode_arm64_bl
    rw [i64_shr_i32_ok deltaBytes 2#i32 (by decide) (by decide)]
    simp only [bind_ok, lift]
    let wordsScalar : Std.I64 := ⟨words⟩
    change (if (((deltaBytes &&& 3#i64) != 0#i64) || (wordsScalar < ARM64_IMM26_MIN)) ||
        (wordsScalar > ARM64_IMM26_MAX)
      then ok core.option.Option.None
      else _) = ok core.option.Option.None
    rcases hBad with hUnalign | hBadRange
    · have hNe : (deltaBytes &&& 3#i64) ≠ 0#i64 := by
        intro hEq
        apply hUnalign
        have := congrArg IScalar.bv hEq
        simpa using this
      simp [hNe]
    · rcases hBadRange with hLo | hHi
      · have hLt : wordsScalar < ARM64_IMM26_MIN := by
          rw [BitVec.sle_eq_decide] at hLo
          simp only [decide_eq_true_eq, not_le] at hLo
          simpa [wordsScalar, i64_mk_val, ARM64_IMM26_MIN, IScalar.lt_equiv] using hLo
        simp [hLt]
      · have hGt : wordsScalar > ARM64_IMM26_MAX := by
          rw [BitVec.sle_eq_decide] at hHi
          simp only [decide_eq_true_eq, not_le] at hHi
          simpa [wordsScalar, i64_mk_val, ARM64_IMM26_MAX, IScalar.lt_equiv] using hHi
        simp [hGt]

/-! ## Section 4: Checked ARM64 `CBZ`/`CBNZ` Encoder Roundtrip -/

/-- `encode_arm64_cbz_cbnz` enforces `reg < 32`, 4-byte alignment, and signed
    19-bit word range; preserves the `CBZ_X`/`CBNZ_X` opcode in bits `24..31`
    and `reg` in bits `0..4`; and invertibly encodes `deltaBytes`. -/
theorem encode_arm64_cbz_cbnz_roundtrip
    (isCbnz : Bool) (reg : Std.U8) (deltaBytes : Std.I64) :
    let words : BitVec 64 := deltaBytes.bv.sshiftRight 2
    ((reg.bv < 32#8 ∧
      (deltaBytes.bv &&& 3#64) = 0#64 ∧
      BitVec.sle (-262144#64) words ∧
      BitVec.sle words 262143#64) →
      ∃ word : Std.U32,
        encode_arm64_cbz_cbnz isCbnz reg deltaBytes = ok (core.option.Option.Some word) ∧
        (word.bv &&& 0xff000000#32) = (if isCbnz then ARM64_CBNZ_X.bv else ARM64_CBZ_X.bv) ∧
        (word.bv &&& 31#32) = reg.bv.zeroExtend 32 ∧
        arm64CbzImm19Bytes word.bv = deltaBytes.bv) ∧
    ((¬ (reg.bv < 32#8) ∨
      (deltaBytes.bv &&& 3#64) ≠ 0#64 ∨
      ¬ BitVec.sle (-262144#64) words ∨
      ¬ BitVec.sle words 262143#64) →
      encode_arm64_cbz_cbnz isCbnz reg deltaBytes = ok core.option.Option.None) := by
  intro words
  let opBv : BitVec 32 := if isCbnz then 0xb5000000#32 else 0xb4000000#32
  have hOpChoice : opBv = 0xb4000000#32 ∨ opBv = 0xb5000000#32 := by
    cases isCbnz <;> simp [opBv]
  have hOpEq : opBv = (if isCbnz then ARM64_CBNZ_X.bv else ARM64_CBZ_X.bv) := by
    cases isCbnz <;> simp [opBv, ARM64_CBNZ_X, ARM64_CBZ_X]
  constructor
  · intro ⟨hReg, hAlign, hLo, hHi⟩
    have hBv := bv_arm64_cbz_cbnz_roundtrip opBv reg.bv deltaBytes.bv hOpChoice hReg hAlign hLo hHi
    let wordsScalar : Std.I64 := ⟨words⟩
    have hNotGe32 : ¬ (reg >= 32#u8) := by
      intro hGe
      have hGeNat : 32 ≤ reg.val := by simpa [UScalar.le_equiv] using hGe
      have hLtNat : reg.val < 32 := hReg
      omega
    have hMaskEq : (deltaBytes &&& 3#i64) = 0#i64 := by
      apply i64_eq_of_bv_eq
      exact hAlign
    have hNotLo : ¬ (wordsScalar < ARM64_IMM19_MIN) := by
      intro hLt
      have hLtInt : words.toInt < -262144 := by
        simpa [wordsScalar, i64_mk_val, ARM64_IMM19_MIN, IScalar.lt_equiv] using hLt
      have hLeInt : (-262144 : Int) ≤ words.toInt := by
        rw [BitVec.sle_eq_decide] at hLo
        simpa using hLo
      omega
    have hNotHi : ¬ (wordsScalar > ARM64_IMM19_MAX) := by
      intro hGt
      have hGtInt : 262143 < words.toInt := by
        simpa [wordsScalar, i64_mk_val, ARM64_IMM19_MAX, IScalar.lt_equiv] using hGt
      have hLeInt : words.toInt ≤ 262143 := by
        rw [BitVec.sle_eq_decide] at hHi
        simpa using hHi
      omega
    let resultWord : Std.U32 :=
      ⟨(opBv ||| ((words.truncate 32 &&& 0x7ffff#32) <<< 5)) ||| reg.bv.zeroExtend 32⟩
    refine ⟨resultWord, ?_, by rw [← hOpEq]; exact hBv.1, hBv.2.1, hBv.2.2⟩
    unfold encode_arm64_cbz_cbnz
    rw [i64_shr_i32_ok deltaBytes 2#i32 (by decide) (by decide)]
    simp only [bind_ok, lift]
    have hCondFalse :
        ((((reg >= 32#u8) || ((deltaBytes &&& 3#i64) != 0#i64)) ||
          (wordsScalar < ARM64_IMM19_MIN)) || (wordsScalar > ARM64_IMM19_MAX)) = false := by
      simp [hNotGe32, hMaskEq, hNotLo, hNotHi]
    have hWordsEq : (⟨deltaBytes.bv.sshiftRight (2#i32).toNat⟩ : Std.I64) = wordsScalar := rfl
    rw [hWordsEq, hCondFalse]
    simp only [Bool.false_eq_true, ↓reduceIte]
    cases isCbnz
    · simp only [Bool.false_eq_true, ↓reduceIte, bind_ok]
      rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
      simp only [bind_ok]
      apply congrArg ok
      apply congrArg core.option.Option.Some
      apply u32_eq_of_bv_eq
      change (ARM64_CBZ_X.bv ||| ((U32.bv (IScalar.hcast .U32 wordsScalar) &&& 524287#32) <<< 5)) |||
        U32.bv (UScalar.cast .U32 reg) = resultWord.bv
      rw [i64_hcast_u32_bv, u8_cast_u32_bv]
      simp only [resultWord, opBv, wordsScalar, ARM64_CBZ_X]
      rfl
    · simp only [↓reduceIte, bind_ok]
      rw [u32_shl_i32_ok _ 5#i32 (by decide) (by decide)]
      simp only [bind_ok]
      apply congrArg ok
      apply congrArg core.option.Option.Some
      apply u32_eq_of_bv_eq
      change (ARM64_CBNZ_X.bv ||| ((U32.bv (IScalar.hcast .U32 wordsScalar) &&& 524287#32) <<< 5)) |||
        U32.bv (UScalar.cast .U32 reg) = resultWord.bv
      rw [i64_hcast_u32_bv, u8_cast_u32_bv]
      simp only [resultWord, opBv, wordsScalar, ARM64_CBNZ_X]
      rfl
  · intro hBad
    unfold encode_arm64_cbz_cbnz
    rw [i64_shr_i32_ok deltaBytes 2#i32 (by decide) (by decide)]
    simp only [bind_ok, lift]
    let wordsScalar : Std.I64 := ⟨words⟩
    have hWordsEq : (⟨deltaBytes.bv.sshiftRight (2#i32).toNat⟩ : Std.I64) = wordsScalar := rfl
    rw [hWordsEq]
    rcases hBad with hReg | hRest
    · have hGe : reg >= 32#u8 := by
        have hGeNat : 32 ≤ reg.val := by
          change ¬ (reg.val < 32) at hReg; omega
        simpa [UScalar.le_equiv] using hGeNat
      simp [hGe]
    · rcases hRest with hUnalign | hRange
      · have hNe : (deltaBytes &&& 3#i64) ≠ 0#i64 := by
          intro hEq
          apply hUnalign
          have := congrArg IScalar.bv hEq
          simpa using this
        simp [hNe]
      · rcases hRange with hLo | hHi
        · have hLt : wordsScalar < ARM64_IMM19_MIN := by
            rw [BitVec.sle_eq_decide] at hLo
            simp only [decide_eq_true_eq, not_le] at hLo
            simpa [wordsScalar, i64_mk_val, ARM64_IMM19_MIN, IScalar.lt_equiv] using hLo
          simp [hLt]
        · have hGt : wordsScalar > ARM64_IMM19_MAX := by
            rw [BitVec.sle_eq_decide] at hHi
            simp only [decide_eq_true_eq, not_le] at hHi
            simpa [wordsScalar, i64_mk_val, ARM64_IMM19_MAX, IScalar.lt_equiv] using hHi
          simp [hGt]

end BuriKernel.Verification.AsmX8664
