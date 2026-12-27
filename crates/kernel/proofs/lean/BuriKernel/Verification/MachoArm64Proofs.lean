import BuriKernel.Verification.MachoArm64Spec
import BuriKernel.Verification.Elf64Proofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's ARM64 Mach-O Linker Kernel

Every theorem below proves bit-exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.macho_arm64.*`), called by
`cli/src/build/splice.rs` and `cli/src/build/direct.rs`:

1. `encode_adrp_ldr_br_stub_sound`: whenever `encode_adrp_ldr_br_stub` returns
   `Some [w0, w1, w2]`, `slot_addr` is 8-byte aligned, the signed 4 KiB page
   delta is within `[-2^20, 2^20 - 1]` (`±4 GiB`), `w0` encodes `ADRP X16`
   recovering the exact signed 21-bit page delta, `w1` encodes `LDR X16` with
   the exact scaled 12-bit offset, and `w2` is `BR X16`.
2. `encode_pageoff12_sound`: preserves all opcode and register bits outside
   bits `10..21` and encodes the exact scaled page offset when aligned.
3. `encode_chained_bind_64_sound`: encodes non-overlapping bind flag, 8-bit
   addend, and 24-bit ordinal with zero reserved bits.
4. `encode_chained_rebase_64_sound`: enforces 36-bit offset range with bind
   bit 63 cleared.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open BuriKernel.Verification.Elf64

namespace BuriKernel.Verification.MachoArm64

/-! ## Helper Bit-Vector Lemmas (Discharged by `bv_decide`) -/

private theorem u32_eq_of_bv_eq {a b : Std.U32} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem bv_stub_words_sound (stubBv slotBv : BitVec 64)
    (hRange : ((slotBv >>> 12) - (stubBv >>> 12)).sshiftRight 20 = 0#64 ∨
              ((slotBv >>> 12) - (stubBv >>> 12)).sshiftRight 20 = (-1#64)) :
    let pages : BitVec 64 := (slotBv >>> 12) - (stubBv >>> 12)
    let p : BitVec 32 := pages.truncate 32
    let w0 : BitVec 32 :=
      (0x90000010#32 ||| ((p &&& 3#32) <<< 29)) ||| (((p >>> 2) &&& 0x7ffff#32) <<< 5)
    let w1 : BitVec 32 :=
      0xf9400210#32 ||| ((((slotBv &&& 0xfff#64) >>> 3).truncate 32) <<< 10)
    (w0 &&& 0x9f00001f#32) = 0x90000010#32 ∧
    BitVec.signExtend 64 (arm64AdrpImm21 w0) = pages ∧
    (w1 &&& 0xffc003ff#32) = 0xf9400210#32 ∧
    (arm64Imm12 w1) = ((slotBv &&& 0xfff#64) >>> 3).truncate 32 := by
  dsimp only [arm64AdrpImm21, arm64Imm12]
  rcases hRange with h0 | h1 <;> bv_decide

private theorem bv_page_delta_toInt (stubBv slotBv : BitVec 64) :
    ((slotBv >>> 12) - (stubBv >>> 12)).toInt =
      (slotBv.toNat / 4096 : Int) - (stubBv.toNat / 4096 : Int) := by
  have hSlot : (slotBv >>> 12).toNat = slotBv.toNat / 4096 := by
    rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]
  have hStub : (stubBv >>> 12).toNat = stubBv.toNat / 4096 := by
    rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]
  have hSlotLt : slotBv.toNat / 4096 < 2 ^ 52 := by
    have := slotBv.isLt; omega
  have hStubLt : stubBv.toNat / 4096 < 2 ^ 52 := by
    have := stubBv.isLt; omega
  rw [BitVec.toInt_eq_toNat_cond]
  by_cases hGe : (stubBv >>> 12).toNat ≤ (slotBv >>> 12).toNat
  · have hSubNat : ((slotBv >>> 12) - (stubBv >>> 12)).toNat =
        (slotBv >>> 12).toNat - (stubBv >>> 12).toNat :=
      BitVec.toNat_sub_of_le (BitVec.le_def.mpr hGe)
    have hSmall : 2 * ((slotBv >>> 12) - (stubBv >>> 12)).toNat < 2 ^ 64 := by omega
    simp only [hSmall, ↓reduceIte, hSubNat]
    omega
  · have hSubNat : ((slotBv >>> 12) - (stubBv >>> 12)).toNat =
        2 ^ 64 - (stubBv >>> 12).toNat + (slotBv >>> 12).toNat := by
      rw [BitVec.toNat_sub]
      omega
    have hLarge : ¬ (2 * ((slotBv >>> 12) - (stubBv >>> 12)).toNat < 2 ^ 64) := by omega
    simp only [hLarge, ↓reduceIte, hSubNat]
    omega

private theorem bv_slot_align_mod8 (slotBv : BitVec 64) (hAlign : (slotBv &&& 7#64) = 0#64) :
    slotBv.toNat % 8 = 0 ∧
    (((slotBv &&& 0xfff#64) >>> 3).truncate 32).toNat * 8 = slotBv.toNat % 4096 := by
  have hMod8 : slotBv.toNat % 8 = 0 := by
    have h := congrArg BitVec.toNat hAlign
    have hAnd : (slotBv &&& 7#64).toNat = slotBv.toNat % 8 := by
      rw [BitVec.toNat_and]
      exact Nat.and_two_pow_sub_one_eq_mod slotBv.toNat 3
    rw [hAnd] at h
    exact h
  have hAnd4096 : (slotBv &&& 0xfff#64).toNat = slotBv.toNat % 4096 := by
    rw [BitVec.toNat_and]
    exact Nat.and_two_pow_sub_one_eq_mod slotBv.toNat 12
  have hShr3 : ((slotBv &&& 0xfff#64) >>> 3).toNat = (slotBv.toNat % 4096) / 8 := by
    rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow, hAnd4096]
  have hTrunc : (((slotBv &&& 0xfff#64) >>> 3).truncate 32).toNat = (slotBv.toNat % 4096) / 8 := by
    simp only [BitVec.truncate, BitVec.toNat_setWidth, hShr3]
    have hLt : (slotBv.toNat % 4096) / 8 < 2 ^ 32 := by omega
    exact Nat.mod_eq_of_lt hLt
  refine ⟨hMod8, ?_⟩
  rw [hTrunc]
  omega

private theorem bv_pageoff12_sound (insn : BitVec 32) (low : BitVec 32) (scale : BitVec 32)
    (hLow : low < 0x1000#32)
    (hScale : scale ≤ 4#32)
    (hAlign : (low &&& ((1#32 <<< scale) - 1#32)) = 0#32) :
    let patched := (insn &&& ~~~(0xfff#32 <<< 10)) ||| ((low >>> scale) <<< 10)
    (patched &&& ~~~(0xfff#32 <<< 10)) = (insn &&& ~~~(0xfff#32 <<< 10)) ∧
    arm64Imm12 patched = low >>> scale ∧
    (low >>> scale) <<< scale = low := by
  dsimp only [arm64Imm12]
  bv_decide

private theorem bv_chained_bind_64_sound (ordBv : BitVec 32) (addBv : BitVec 64)
    (hAddLo : BitVec.sle 0#64 addBv = true)
    (hAddHi : BitVec.sle addBv 255#64 = true)
    (hOrd : ordBv < (1#32 <<< 24)) :
    let word : BitVec 64 := ((1#64 <<< 63) ||| (addBv <<< 24)) ||| ordBv.setWidth 64
    (word >>> 63) = 1#64 ∧
    ((word >>> 32) &&& 0x7fffffff#64) = 0#64 ∧
    ((word >>> 24) &&& 0xff#64) = addBv ∧
    (word &&& 0xffffff#64) = ordBv.setWidth 64 := by
  bv_decide

private theorem bv_chained_rebase_64_bit63 (offBv : BitVec 64) (hLt : offBv < (1#64 <<< 36)) :
    (offBv >>> 63) = 0#64 := by
  bv_decide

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

private theorem iscalar_hcast_u64_bv (x : Std.I64) :
    (IScalar.hcast .U64 x).bv = x.bv := by
  unfold IScalar.hcast
  change BitVec.signExtend 64 x.bv = x.bv
  bv_decide

private theorem uscalar_cast_u32_bv (x : Std.U64) :
    (UScalar.cast .U32 x).bv = x.bv.truncate 32 := by
  unfold UScalar.cast
  change BitVec.setWidth 32 x.bv = BitVec.truncate 32 x.bv
  rfl

private theorem uscalar_cast_u64_bv (x : Std.U32) :
    (UScalar.cast .U64 x).bv = x.bv.setWidth 64 := by
  unfold UScalar.cast
  rfl

/-! ## Headline Theorems -/

/-- **Headline Mach-O ARM64 Theorem 1**: `macho_arm64.encode_adrp_ldr_br_stub`
    succeeds only when `slot_addr` is 8-byte aligned and the signed 4 KiB page
    delta lies in `[-2^20, 2^20 - 1]` (`±4 GiB`), and emits the exact
    `ADRP X16 + LDR X16 + BR X16` sequence recovering both page delta and
    scaled 12-bit offset. -/
theorem encode_adrp_ldr_br_stub_sound (stub_addr slot_addr : Std.U64)
    (arr : Array Std.U32 3#usize)
    (hOk : buri_kernel.macho_arm64.encode_adrp_ldr_br_stub stub_addr slot_addr =
      ok (core.option.Option.Some arr)) :
    ∃ w0 w1 w2 : Std.U32,
      arr = Array.make 3#usize [w0, w1, w2] ∧
      StubEncodingValid stub_addr slot_addr w0 w1 w2 := by
  unfold buri_kernel.macho_arm64.encode_adrp_ldr_br_stub at hOk
  simp only [lift, bind_ok] at hOk
  split at hOk
  · simp at hOk
  · rename_i hMisalign
    have hAlignBv : (slot_addr.bv &&& 7#64) = 0#64 := by
      simp only [bne_iff_ne, ne_eq, not_not] at hMisalign
      exact congrArg UScalar.bv hMisalign
    have hShr12 : ∀ x : Std.U64, (x >>> 12#i32) = ok ⟨x.bv >>> 12⟩ := by
      intro x
      change UScalar.shiftRight_IScalar x 12#i32 = ok ⟨x.bv >>> 12⟩
      unfold UScalar.shiftRight_IScalar UScalar.shiftRight
      simp [BitVec.ushiftRight_eq]
    have hWrapSub : core.num.U64.wrapping_sub ⟨slot_addr.bv >>> 12⟩ ⟨stub_addr.bv >>> 12⟩ =
        ok ⟨(slot_addr.bv >>> 12) - (stub_addr.bv >>> 12)⟩ := rfl
    simp only [hShr12, hWrapSub, bind_ok] at hOk
    let pages : Std.I64 :=
      UScalar.hcast .I64 (⟨(slot_addr.bv >>> 12) - (stub_addr.bv >>> 12)⟩ : Std.U64)
    have hPagesBv : pages.bv = (slot_addr.bv >>> 12) - (stub_addr.bv >>> 12) :=
      uscalar_hcast_i64_bv _
    obtain ⟨fitsRes, hFitsEq, hFitsIff⟩ := fits_signed_sound pages 21#u32
    change (do
      let b ← buri_kernel.elf64.fits_signed pages 21#u32
      if b then _ else ok core.option.Option.None) =
      ok (core.option.Option.Some arr) at hOk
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
        have hIff := (bv64_sshiftRight_top_iff pages.bv 20 (by omega))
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
      have hShr3 : ∀ x : Std.U64, (x >>> 3#i32) = ok ⟨x.bv >>> 3⟩ := by
        intro x
        change UScalar.shiftRight_IScalar x 3#i32 = ok ⟨x.bv >>> 3⟩
        unfold UScalar.shiftRight_IScalar UScalar.shiftRight
        simp [BitVec.ushiftRight_eq]
      have hShl10 : ∀ x : Std.U32, (x <<< 10#i32) = ok ⟨x.bv <<< 10⟩ := by
        intro x
        change UScalar.shiftLeft_IScalar x 10#i32 = ok ⟨x.bv <<< 10⟩
        unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
        simp [BitVec.shiftLeft_eq]
      simp only [hShl29, hShr2, hShl5, hShr3, hShl10, bind_ok, ok.injEq] at hOk
      injection hOk with hOk
      let p : BitVec 32 := ((slot_addr.bv >>> 12) - (stub_addr.bv >>> 12)).truncate 32
      let w0 : Std.U32 :=
        ⟨(0x90000010#32 ||| ((p &&& 3#32) <<< 29)) ||| (((p >>> 2) &&& 0x7ffff#32) <<< 5)⟩
      let w1 : Std.U32 :=
        ⟨0xf9400210#32 ||| ((((slot_addr.bv &&& 0xfff#64) >>> 3).truncate 32) <<< 10)⟩
      let w2 : Std.U32 := buri_kernel.macho_arm64.BR_X16
      have hW0Eq :
          (buri_kernel.macho_arm64.ADRP_X16_BASE |||
              ⟨((IScalar.hcast .U32 pages &&& 3#u32).bv <<< 29)⟩) |||
            ⟨(((⟨(IScalar.hcast .U32 pages).bv >>> 2⟩ : Std.U32) &&& 524287#u32).bv <<< 5)⟩ = w0 := by
        apply u32_eq_of_bv_eq
        simp only [UScalar.bv_or, UScalar.bv_and, iscalar_hcast_u32_bv, hPagesBv]
        unfold w0 p buri_kernel.macho_arm64.ADRP_X16_BASE
        rfl
      have hW1Eq :
          buri_kernel.macho_arm64.LDR_X16_X16_BASE |||
            ⟨(UScalar.cast .U32 ⟨(slot_addr &&& 4095#u64).bv >>> 3⟩).bv <<< 10⟩ = w1 := by
        apply u32_eq_of_bv_eq
        simp only [UScalar.bv_or, uscalar_cast_u32_bv, UScalar.bv_and]
        unfold w1 buri_kernel.macho_arm64.LDR_X16_X16_BASE
        rfl
      have hArrEq : arr = Array.make 3#usize [w0, w1, w2] := by
        rw [← hOk, hW0Eq, hW1Eq]
      refine ⟨w0, w1, w2, hArrEq, ?_⟩
      unfold StubEncodingValid
      have hTop' : ((slot_addr.bv >>> 12) - (stub_addr.bv >>> 12)).sshiftRight 20 = 0#64 ∨
          ((slot_addr.bv >>> 12) - (stub_addr.bv >>> 12)).sshiftRight 20 = (-1#64) := by
        simpa [hPagesBv] using hTop
      have hBv := bv_stub_words_sound stub_addr.bv slot_addr.bv hTop'
      have hDelta := bv_page_delta_toInt stub_addr.bv slot_addr.bv
      have hMod := bv_slot_align_mod8 slot_addr.bv hAlignBv
      have hPageVal : pages.val = (slot_addr.val / 4096 : Int) - (stub_addr.val / 4096 : Int) := by
        change pages.bv.toInt = _
        rw [hPagesBv, hDelta]
        rfl
      have hW0Op : (w0.bv &&& 0x9f00001f#32) = 0x90000010#32 := hBv.1
      have hW0Imm : (BitVec.signExtend 64 (arm64AdrpImm21 w0.bv)).toInt =
          (slot_addr.val / 4096 : Int) - (stub_addr.val / 4096 : Int) := by
        rw [hBv.2.1, hDelta]; rfl
      have hW1Op : (w1.bv &&& 0xffc003ff#32) = 0xf9400210#32 := hBv.2.2.1
      have hW1Imm : (arm64Imm12 w1.bv).toNat * 8 = slot_addr.val % 4096 := by
        rw [hBv.2.2.2]; exact hMod.2
      have hW2 : w2.bv = 0xd61f0200#32 := by
        unfold w2 buri_kernel.macho_arm64.BR_X16; rfl
      exact ⟨hMod.1, by omega, by omega, hW0Op, hW0Imm, hW1Op, hW1Imm, hW2⟩

/-- **Headline Mach-O ARM64 Theorem 2**: `macho_arm64.encode_pageoff12`
    preserves all bits outside `10..21` and encodes the exact scaled 12-bit
    page offset when aligned to `2 ^ pageOffsetScale insn`. -/
theorem encode_pageoff12_sound (insn : Std.U32) (target_addr : Std.U64) (patched : Std.U32)
    (hOk : buri_kernel.macho_arm64.encode_pageoff12 insn target_addr =
      ok (core.option.Option.Some patched)) :
    (patched.bv &&& ~~~(0xfff#32 <<< 10)) = (insn.bv &&& ~~~(0xfff#32 <<< 10)) ∧
    (arm64Imm12 patched.bv).toNat * (2 ^ pageOffsetScale insn.bv) = target_addr.val % 4096 := by
  unfold buri_kernel.macho_arm64.encode_pageoff12 at hOk
  simp only [lift, bind_ok] at hOk
  have hShr30 : (insn >>> 30#i32) = ok ⟨insn.bv >>> 30⟩ := by
    change UScalar.shiftRight_IScalar insn 30#i32 = ok ⟨insn.bv >>> 30⟩
    unfold UScalar.shiftRight_IScalar UScalar.shiftRight
    simp [BitVec.ushiftRight_eq]
  let low : Std.U32 := UScalar.cast .U32 (target_addr &&& 4095#u64)
  have hLowBv : low.bv = (target_addr.bv &&& 0xfff#64).truncate 32 := by
    simp only [low, uscalar_cast_u32_bv, UScalar.bv_and]; rfl
  have hLowLt : low.bv < 0x1000#32 := by
    rw [hLowBv]; bv_decide
  have hLowNat : low.bv.toNat = target_addr.val % 4096 := by
    rw [hLowBv]
    simp only [BitVec.truncate, BitVec.toNat_setWidth]
    have hAnd : (target_addr.bv &&& 0xfff#64).toNat = target_addr.bv.toNat % 4096 := by
      rw [BitVec.toNat_and]
      exact Nat.and_two_pow_sub_one_eq_mod target_addr.bv.toNat 12
    rw [hAnd]
    have hLt : target_addr.bv.toNat % 4096 < 2 ^ 32 := by omega
    exact Nat.mod_eq_of_lt hLt
  let scale : Std.U32 :=
    if (insn &&& 989855744#u32) = 956301312#u32 then
      if (insn &&& 75497472#u32) = 75497472#u32 then 4#u32
      else ⟨insn.bv >>> 30⟩
    else 0#u32
  have hScaleBind :
      (if (insn &&& 989855744#u32) = 956301312#u32
       then if (insn &&& 75497472#u32) = 75497472#u32 then ok 4#u32 else insn >>> 30#i32
       else ok 0#u32) = ok scale := by
    dsimp only [scale]
    split_ifs <;> simp [hShr30]
  rw [hScaleBind] at hOk
  simp only [bind_ok] at hOk
  have hScaleLe4 : scale.bv ≤ 4#32 := by
    dsimp only [scale]
    split_ifs
    · change 4#32 ≤ 4#32; decide
    · change (insn.bv >>> 30) ≤ 4#32; bv_decide
    · change 0#32 ≤ 4#32; decide
  have hScaleVal : scale.val = pageOffsetScale insn.bv := by
    dsimp only [scale, pageOffsetScale]
    have hLoadIff : ((insn &&& 989855744#u32) = 956301312#u32) ↔
        ((insn.bv &&& 0x3b000000#32) = 0x39000000#32) := by
      constructor
      · intro h; exact congrArg UScalar.bv h
      · intro h; exact congrArg (UScalar.mk (ty := .U32)) h
    have hWideIff : ((insn &&& 75497472#u32) = 75497472#u32) ↔
        ((insn.bv &&& 0x04800000#32) = 0x04800000#32) := by
      constructor
      · intro h; exact congrArg UScalar.bv h
      · intro h; exact congrArg (UScalar.mk (ty := .U32)) h
    by_cases hL : (insn &&& 989855744#u32) = 956301312#u32
    · have hL' := hLoadIff.mp hL
      by_cases hW : (insn &&& 75497472#u32) = 75497472#u32
      · have hW' := hWideIff.mp hW
        simp [hL, hL', hW, hW']
      · have hW' : ¬ ((insn.bv &&& 0x04800000#32) = 0x04800000#32) := fun h => hW (hWideIff.mpr h)
        simp [hL, hL', hW, hW']; rfl
    · have hL' : ¬ ((insn.bv &&& 0x3b000000#32) = 0x39000000#32) := fun h => hL (hLoadIff.mpr h)
      simp [hL, hL']
  have hScaleLt32 : scale.val < 32 := by
    have hLe : scale.bv.toNat ≤ 4 := BitVec.le_def.mp hScaleLe4
    change scale.bv.toNat < 32; omega
  have hShl1 : (1#u32 <<< scale) = ok ⟨1#32 <<< scale.bv⟩ := by
    change UScalar.shiftLeft_UScalar 1#u32 scale = ok ⟨1#32 <<< scale.bv⟩
    unfold UScalar.shiftLeft_UScalar UScalar.shiftLeft
    simp [hScaleLt32, BitVec.shiftLeft_eq]
  rw [hShl1] at hOk
  simp only [bind_ok] at hOk
  have hWrapSub : core.num.U32.wrapping_sub ⟨1#32 <<< scale.bv⟩ 1#u32 =
      ok ⟨(1#32 <<< scale.bv) - 1#32⟩ := rfl
  rw [hWrapSub] at hOk
  simp only [bind_ok] at hOk
  split at hOk
  · simp at hOk
  · rename_i hMisalign
    have hAlignBv : (low.bv &&& ((1#32 <<< scale.bv) - 1#32)) = 0#32 := by
      simp only [bne_iff_ne, ne_eq, not_not] at hMisalign
      exact congrArg UScalar.bv hMisalign
    have hShrScale : (low >>> scale) = ok ⟨low.bv >>> scale.bv⟩ := by
      change UScalar.shiftRight_UScalar low scale = ok ⟨low.bv >>> scale.bv⟩
      unfold UScalar.shiftRight_UScalar UScalar.shiftRight
      simp [hScaleLt32, BitVec.ushiftRight_eq]
    have hShl10 : ∀ x : Std.U32, (x <<< 10#i32) = ok ⟨x.bv <<< 10⟩ := by
      intro x
      change UScalar.shiftLeft_IScalar x 10#i32 = ok ⟨x.bv <<< 10⟩
      unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
      simp [BitVec.shiftLeft_eq]
    change (do
      let scaled ← low >>> scale
      let i5 ← 4095#u32 <<< 10#i32
      let i8 ← scaled <<< 10#i32
      ok (core.option.Option.Some (insn &&& ~~~i5 ||| i8))) =
      ok (core.option.Option.Some patched) at hOk
    simp only [hShrScale, hShl10, bind_ok, ok.injEq] at hOk
    injection hOk with hOk
    have hBv := bv_pageoff12_sound insn.bv low.bv scale.bv hLowLt hScaleLe4 hAlignBv
    have hPatchedBv : patched.bv =
        (insn.bv &&& ~~~(0xfff#32 <<< 10)) ||| ((low.bv >>> scale.bv) <<< 10) := by
      rw [← hOk]; rfl
    rw [hPatchedBv]
    refine ⟨hBv.1, ?_⟩
    rw [hBv.2.1, ← hScaleVal]
    have hShiftMul : ((low.bv >>> scale.bv) <<< scale.bv).toNat =
        (low.bv >>> scale.bv).toNat * 2 ^ scale.val := by
      change ((low.bv >>> scale.bv) <<< scale.bv.toNat).toNat = _
      rw [BitVec.toNat_shiftLeft]
      have hShrLe : (low.bv >>> scale.bv).toNat ≤ 4095 := by
        have hL : low.bv.toNat < 4096 := hLowLt
        change (low.bv >>> scale.bv.toNat).toNat ≤ 4095
        rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]
        exact Nat.le_trans (Nat.div_le_self _ _) (by omega)
      have hPowLe : 2 ^ scale.val ≤ 16 := by
        have hS : scale.val ≤ 4 := BitVec.le_def.mp hScaleLe4
        have : 2 ^ scale.val ≤ 2 ^ 4 := Nat.pow_le_pow_right (by omega) hS
        omega
      have hNoOv : (low.bv >>> scale.bv).toNat * 2 ^ scale.val < 2 ^ 32 := by
        have := Nat.mul_le_mul hShrLe hPowLe
        omega
      rw [Nat.shiftLeft_eq]
      exact Nat.mod_eq_of_lt hNoOv
    rw [← hShiftMul, hBv.2.2, hLowNat]

/-- **Headline Mach-O ARM64 Theorem 3**: `macho_arm64.encode_chained_bind_64`
    enforces `0 ≤ addend ≤ 255` and `ordinal < 2^24`, and packs the bind bit,
    addend, and ordinal with zero bit overlap. -/
theorem encode_chained_bind_64_sound (ordinal : Std.U32) (addend : Std.I64) (word : Std.U64)
    (hOk : buri_kernel.macho_arm64.encode_chained_bind_64 ordinal addend =
      ok (core.option.Option.Some word)) :
    ChainedBind64Valid ordinal addend word := by
  unfold buri_kernel.macho_arm64.encode_chained_bind_64 at hOk
  have hShl24 : (1#u32 <<< 24#i32) = ok ⟨1#32 <<< 24⟩ := by
    change UScalar.shiftLeft_IScalar 1#u32 24#i32 = ok ⟨1#32 <<< 24⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
    simp [BitVec.shiftLeft_eq]
  rw [hShl24] at hOk
  simp only [bind_ok] at hOk
  split at hOk
  · simp at hOk
  · rename_i hCond
    simp only [Bool.or_eq_true, decide_eq_true_eq, not_or] at hCond
    rcases hCond with ⟨⟨hNeg, hGt255⟩, hOrdGe⟩
    have hShl63 : (1#u64 <<< 63#i32) = ok ⟨1#64 <<< 63⟩ := by
      change UScalar.shiftLeft_IScalar 1#u64 63#i32 = ok ⟨1#64 <<< 63⟩
      unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
      simp [BitVec.shiftLeft_eq]
    have hShl24_64 : ∀ x : Std.U64, (x <<< 24#i32) = ok ⟨x.bv <<< 24⟩ := by
      intro x
      change UScalar.shiftLeft_IScalar x 24#i32 = ok ⟨x.bv <<< 24⟩
      unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
      simp [BitVec.shiftLeft_eq]
    simp only [hShl63, hShl24_64, lift, bind_ok, ok.injEq] at hOk
    injection hOk with hOk
    have hAddLo : 0 ≤ addend.val := by
      change ¬ (addend.val < 0) at hNeg; omega
    have hAddHi : addend.val ≤ 255 := by
      change ¬ (255 < addend.val) at hGt255; omega
    have hOrdLt : ordinal.val < 2 ^ 24 := by
      change ¬ ((1#32 <<< 24).toNat ≤ ordinal.val) at hOrdGe
      have hPow : (1#32 <<< 24).toNat = 2 ^ 24 := by decide
      omega
    have hSleLo : BitVec.sle 0#64 addend.bv = true := by
      rw [BitVec.sle_eq_decide]
      exact decide_eq_true hAddLo
    have hSleHi : BitVec.sle addend.bv 255#64 = true := by
      rw [BitVec.sle_eq_decide]
      exact decide_eq_true hAddHi
    have hOrdBvLt : ordinal.bv < (1#32 <<< 24) := by
      rw [BitVec.lt_def]
      have hPow : (1#32 <<< 24).toNat = 2 ^ 24 := by decide
      change ordinal.val < (1#32 <<< 24).toNat
      omega
    have hBv := bv_chained_bind_64_sound ordinal.bv addend.bv hSleLo hSleHi hOrdBvLt
    have hWordBv : word.bv =
        ((1#64 <<< 63) ||| (addend.bv <<< 24)) ||| ordinal.bv.setWidth 64 := by
      rw [← hOk]
      simp only [UScalar.bv_or, iscalar_hcast_u64_bv, uscalar_cast_u64_bv]
    unfold ChainedBind64Valid
    rw [hWordBv]
    refine ⟨hAddLo, hAddHi, hOrdLt, hBv.1, hBv.2.1, ?_, ?_⟩
    · rw [hBv.2.2.1]
      have hToNat : addend.bv.toNat = addend.val.toNat := by
        have hToInt : addend.val = addend.bv.toInt := rfl
        rw [BitVec.toInt_eq_toNat_cond] at hToInt
        by_cases hSmall : 2 * addend.bv.toNat < 2 ^ 64
        · simp only [hSmall, ↓reduceIte] at hToInt
          omega
        · simp only [hSmall, ↓reduceIte] at hToInt
          have := addend.bv.isLt
          omega
      exact hToNat
    · rw [hBv.2.2.2, BitVec.toNat_setWidth]
      have hLt : ordinal.bv.toNat < 2 ^ 64 := by
        have := ordinal.bv.isLt; omega
      exact Nat.mod_eq_of_lt hLt

/-- **Headline Mach-O ARM64 Theorem 4**: `macho_arm64.encode_chained_rebase_64`
    enforces `target_offset < 2^36` and preserves bit 63 = 0 (rebase tag). -/
theorem encode_chained_rebase_64_sound (target_offset word : Std.U64)
    (hOk : buri_kernel.macho_arm64.encode_chained_rebase_64 target_offset =
      ok (core.option.Option.Some word)) :
    ChainedRebase64Valid target_offset word := by
  unfold buri_kernel.macho_arm64.encode_chained_rebase_64 at hOk
  have hShl36 : (1#u64 <<< 36#i32) = ok ⟨1#64 <<< 36⟩ := by
    change UScalar.shiftLeft_IScalar 1#u64 36#i32 = ok ⟨1#64 <<< 36⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
    simp [BitVec.shiftLeft_eq]
  rw [hShl36] at hOk
  simp only [bind_ok] at hOk
  split at hOk
  · simp at hOk
  · rename_i hGe
    simp only [ok.injEq] at hOk
    injection hOk with hOk
    subst hOk
    have hLt : target_offset.val < 2 ^ 36 := by
      change ¬ ((1#64 <<< 36).toNat ≤ target_offset.val) at hGe
      have hPow : (1#64 <<< 36).toNat = 2 ^ 36 := by decide
      omega
    have hBvLt : target_offset.bv < (1#64 <<< 36) := by
      rw [BitVec.lt_def]
      have hPow : (1#64 <<< 36).toNat = 2 ^ 36 := by decide
      change target_offset.val < (1#64 <<< 36).toNat
      omega
    exact ⟨hLt, rfl, bv_chained_rebase_64_bit63 target_offset.bv hBvLt⟩

end BuriKernel.Verification.MachoArm64
