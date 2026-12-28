import BuriKernel.Verification.StencilExtractSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Stencil Extractor Kernels

Every theorem below proves bit-exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.stencil_extract.*`), with zero
mirrored models and complete proofs:

1. `cond_invert_involution`: inverting an ARM64 `b.cond` or `cbz`/`cbnz` word
   is an exact partial involution, toggling bit 0 (`b.cond`) or bit 24
   (`cbz`/`cbnz`) while preserving all other bits and instruction class.
2. `ls_scale_sound`: `ls_scale` always succeeds (shift amount `< 8 < 32`) and
   computes `1 <<< arm64LsScaleLog w` (`1..=8` for scalar, `16` for 128-bit SIMD `Q`).
3. `to_unsigned_offset_sound`: rewriting an ARM64 load/store into unsigned-offset
   form preserves `Rn`, `Rt`, `size`/`V`/`opc`, and `ls_scale`, writes
   `imm12 & 0xfff` into bits `21..10`, and produces a valid unsigned-offset
   load/store whenever the input was a register-offset load/store.
4. `may_read_sound`: exact specification of the conservative ARM64 GPR-read
   classifier across `b`, `b.cond`, `nop`/hint, `brk`, `bl`, and general encodings.
5. `to_add_sub_imm_sound`: whenever `to_add_sub_imm` succeeds, the input was an
   unshifted `ADD`/`ADDS`/`SUB`/`SUBS`, the output is its immediate form with
   `imm12 = 0`, preserving `sf`/`op`/`S` and `Rd`, never turning `XZR` into `SP`,
   and never commuting `SUB`/`SUBS`.
6. `is_rex_w_sound` & `is_rip_modrm_sound`: exact x86-64 `REX.W` and
   RIP-relative `ModRM` byte specifications.
7. `rip_disp_span_in_bounds`: exact overflow-safe bounds guarantee
   (`prefixBytes ≤ startOff ∧ startOff + 4 ≤ codeLen`) for 4-byte x86-64
   RIP-relative displacement fields.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.stencil_extract
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.StencilExtract

/-! ## Scalar Evaluation Helpers -/

private theorem u32_eq_of_bv_eq {a b : Std.U32} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem u8_eq_of_bv_eq {a b : Std.U8} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

private theorem u32_eq_iff_bv_eq (a b : Std.U32) : (a = b) ↔ (a.bv = b.bv) :=
  ⟨fun h => congrArg UScalar.bv h, u32_eq_of_bv_eq⟩

private theorem u8_eq_iff_bv_eq (a b : Std.U8) : (a = b) ↔ (a.bv = b.bv) :=
  ⟨fun h => congrArg UScalar.bv h, u8_eq_of_bv_eq⟩

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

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

private theorem checked_add_usize_some {x y z : Std.Usize}
    (hAdd : core.num.Usize.checked_add x y = ok (some z)) :
    z.val = x.val + y.val := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize] at hAdd
  obtain ⟨⟨resVal, overflowed⟩, hOvOk, hAfterOv⟩ := rustm_bind_eq_ok hAdd
  have hPairEq := ok_val_inj hOvOk
  have hResEq : resVal = (UScalar.overflowing_add x y).1 := (Prod.mk.inj hPairEq).1.symm
  have hOvEq : overflowed = (UScalar.overflowing_add x y).2 := (Prod.mk.inj hPairEq).2.symm
  cases overflowed with
  | true =>
    simp at hAfterOv
  | false =>
    simp at hAfterOv
    have hZEq : z = resVal := hAfterOv.symm
    have hNoOv : (UScalar.overflowing_add x y).2 = false := hOvEq.symm
    simp only [UScalar.overflowing_add, BitVec.uaddOverflow,
      decide_eq_false_iff_not] at hNoOv
    rw [hZEq, hResEq]
    change (x.bv + y.bv).toNat = x.bv.toNat + y.bv.toNat
    rw [BitVec.toNat_add]
    exact Nat.mod_eq_of_lt (Nat.lt_of_not_ge hNoOv)

/-! ## Pure `BitVec` Lemmas (Discharged by `bv_decide`) -/

private theorem bv_bcond_invert_preserves (w : BitVec 32)
    (h : (w &&& 0xff000010#32) = 0x54000000#32) :
    let w' := w ^^^ 1#32
    (w' &&& 0xff000010#32) = 0x54000000#32 ∧
    (w' ^^^ 1#32) = w ∧
    (w' &&& ~~~1#32) = (w &&& ~~~1#32) := by
  bv_decide

private theorem bv_cbz_invert_not_bcond (w : BitVec 32)
    (hCbz : (w &&& 0x7e000000#32) = 0x34000000#32) :
    (((w ^^^ (1#32 <<< 24)) &&& 0xff000010#32) == 0x54000000#32) = false := by
  bv_decide

private theorem bv_cbz_invert_preserves (w : BitVec 32)
    (hCbz : (w &&& 0x7e000000#32) = 0x34000000#32) :
    let w' := w ^^^ (1#32 <<< 24)
    (w' &&& 0x7e000000#32) = 0x34000000#32 ∧
    (w' ^^^ (1#32 <<< 24)) = w ∧
    (w' &&& ~~~(1#32 <<< 24)) = (w &&& ~~~(1#32 <<< 24)) := by
  bv_decide

private theorem bv_ls_scale_log_lt_8 (w : BitVec 32) :
    arm64LsScaleLog w < 8#32 := by
  dsimp only [arm64LsScaleLog]
  bv_decide

private theorem bv_to_unsigned_offset_fields (w imm12 : BitVec 32) :
    let w' := (((w &&& 0xffc00000#32) ||| (1#32 <<< 24)) ||| ((imm12 &&& 4095#32) <<< 10)) |||
      (w &&& 1023#32)
    arm64Rn w' = arm64Rn w ∧
    arm64Rd w' = arm64Rd w ∧
    arm64Imm12 w' = (imm12 &&& 4095#32) ∧
    (w' &&& 0xffc00000#32) = ((w &&& 0xffc00000#32) ||| 0x01000000#32) ∧
    arm64LsScaleLog w' = arm64LsScaleLog w ∧
    ((w &&& 0x3b200c00#32) = 0x38200800#32 → (w' &&& 0x3b000000#32) = 0x39000000#32) := by
  dsimp only [arm64Rn, arm64Rd, arm64Imm12, arm64LsScaleLog]
  bv_decide

private theorem bv_to_add_sub_imm_fields (w rn : BitVec 32)
    (hRn : rn < 32#32) :
    let rd := w &&& 31#32
    let sfOpS := w &&& 0xe0000000#32
    let w' := ((sfOpS ||| 0x11000000#32) ||| (rn <<< 5)) ||| rd
    (w' &&& 0x1ffffc00#32) = 0x11000000#32 ∧
    (w' &&& 0xe0000000#32) = (w &&& 0xe0000000#32) ∧
    arm64Rd w' = arm64Rd w ∧
    arm64Rn w' = rn ∧
    arm64Imm12 w' = 0#32 := by
  dsimp only [arm64Rd, arm64Rn, arm64Imm12]
  bv_decide

private theorem bv_reg5_lt_32 (w : BitVec 32) :
    ((w >>> 5) &&& 31#32) < 32#32 ∧ ((w >>> 16) &&& 31#32) < 32#32 := by
  bv_decide

/-! ## Section 1: ARM64 `cond_invert` Involution -/

/-- `cond_invert` is an exact partial involution on ARM64 `b.cond` and
    `cbz`/`cbnz` instructions:
    - For `b.cond`, it toggles bit 0 while preserving bits `1..31`.
    - For `cbz`/`cbnz`, it toggles bit 24 while preserving all other bits.
    - Calling `cond_invert` a second time recovers the original word `w`. -/
theorem cond_invert_involution (w w' : Std.U32)
    (hInv : cond_invert w = ok (core.option.Option.Some w')) :
    cond_invert w' = ok (core.option.Option.Some w) ∧
    ((isArm64BCond w.bv = true ∧
      w'.bv = w.bv ^^^ 1#32 ∧
      (w'.bv &&& ~~~1#32) = (w.bv &&& ~~~1#32)) ∨
     (isArm64BCond w.bv = false ∧
      isArm64CbzCbnz w.bv = true ∧
      w'.bv = w.bv ^^^ (1#32 <<< 24) ∧
      (w'.bv &&& ~~~(1#32 <<< 24)) = (w.bv &&& ~~~(1#32 <<< 24)))) := by
  unfold cond_invert at hInv
  simp only [lift, bind_ok] at hInv
  by_cases hBCond : (w &&& 4278190096#u32) = 1409286144#u32
  · simp only [hBCond, ↓reduceIte] at hInv
    have hEq := Option.some.inj (ok_val_inj hInv)
    have hBvCond : (w.bv &&& 0xff000010#32) = 0x54000000#32 := by
      have := congrArg UScalar.bv hBCond
      simpa using this
    have hW'Bv : w'.bv = w.bv ^^^ 1#32 := by
      rw [← hEq]; rfl
    have hPres := bv_bcond_invert_preserves w.bv hBvCond
    have hW'Cond : (w' &&& 4278190096#u32) = 1409286144#u32 := by
      apply u32_eq_of_bv_eq
      change (w'.bv &&& 0xff000010#32) = 0x54000000#32
      rw [hW'Bv]; exact hPres.1
    have hBack : (w' ^^^ 1#u32) = w := by
      apply u32_eq_of_bv_eq
      change (w'.bv ^^^ 1#32) = w.bv
      rw [hW'Bv]; exact hPres.2.1
    refine ⟨?_, Or.inl ⟨?_, hW'Bv, ?_⟩⟩
    · unfold cond_invert
      simp only [lift, bind_ok, hW'Cond, ↓reduceIte, hBack]
    · simp [isArm64BCond, hBvCond]
    · rw [hW'Bv]; exact hPres.2.2
  · simp only [hBCond, ↓reduceIte] at hInv
    by_cases hCbz : (w &&& 2113929216#u32) = 872415232#u32
    · have hShl : (1#u32 <<< 24#i32) = ok ⟨1#32 <<< 24⟩ :=
        u32_shl_i32_ok 1#u32 24#i32 (by decide) (by decide)
      simp only [hCbz, ↓reduceIte, hShl, bind_ok] at hInv
      have hEq := Option.some.inj (ok_val_inj hInv)
      have hNotBvBCond : (w.bv &&& 0xff000010#32) ≠ 0x54000000#32 := by
        intro hEqBv
        apply hBCond
        exact u32_eq_of_bv_eq hEqBv
      have hBvCbz : (w.bv &&& 0x7e000000#32) = 0x34000000#32 := by
        have := congrArg UScalar.bv hCbz
        simpa using this
      have hW'Bv : w'.bv = w.bv ^^^ (1#32 <<< 24) := by
        rw [← hEq]; rfl
      have hNotW'BCondBv := bv_cbz_invert_not_bcond w.bv hBvCbz
      have hPres := bv_cbz_invert_preserves w.bv hBvCbz
      have hW'NotBCond : (w' &&& 4278190096#u32) ≠ 1409286144#u32 := by
        intro hEqW'
        have hEqBv := congrArg UScalar.bv hEqW'
        change (w'.bv &&& 0xff000010#32) = 0x54000000#32 at hEqBv
        rw [hW'Bv] at hEqBv
        rw [show (1#32 <<< 24) = 16777216#32 from by decide] at hEqBv
        simp [hEqBv] at hNotW'BCondBv
      have hW'Cbz : (w' &&& 2113929216#u32) = 872415232#u32 := by
        apply u32_eq_of_bv_eq
        change (w'.bv &&& 0x7e000000#32) = 0x34000000#32
        rw [hW'Bv]; exact hPres.1
      have hBack : (w' ^^^ ⟨1#32 <<< 24⟩) = w := by
        apply u32_eq_of_bv_eq
        change (w'.bv ^^^ (1#32 <<< 24)) = w.bv
        rw [hW'Bv]; exact hPres.2.1
      refine ⟨?_, Or.inr ⟨?_, ?_, hW'Bv, ?_⟩⟩
      · unfold cond_invert
        simp only [lift, bind_ok, hW'NotBCond, ↓reduceIte, hW'Cbz, hShl, hBack]
      · simp [isArm64BCond, hNotBvBCond]
      · simp [isArm64CbzCbnz, hBvCbz]
      · rw [hW'Bv]; exact hPres.2.2
    · simp only [hCbz, ↓reduceIte] at hInv
      exact absurd (ok_val_inj hInv) (by simp)

/-! ## Section 2: ARM64 Load/Store Scale & Unsigned-Offset Rewrite -/

/-- `ls_scale` always succeeds without shift overflow and computes the exact
    access size in bytes (`1 <<< arm64LsScaleLog w`). -/
theorem ls_scale_sound (w : Std.U32) :
    ls_scale w = ok ⟨1#32 <<< (arm64LsScaleLog w.bv).toNat⟩ := by
  unfold ls_scale
  have hShr30 : (w >>> 30#i32) = ok ⟨w.bv >>> 30⟩ :=
    u32_shr_i32_ok w 30#i32 (by decide) (by decide)
  have hShr26 : (w >>> 26#i32) = ok ⟨w.bv >>> 26⟩ :=
    u32_shr_i32_ok w 26#i32 (by decide) (by decide)
  have hShr23 : (w >>> 23#i32) = ok ⟨w.bv >>> 23⟩ :=
    u32_shr_i32_ok w 23#i32 (by decide) (by decide)
  simp only [lift, bind_ok, hShr30, hShr26, hShr23]
  let vAndOpc : Std.U32 :=
    ((⟨w.bv >>> 26⟩ : Std.U32) &&& 1#u32) &&& ((⟨w.bv >>> 23⟩ : Std.U32) &&& 1#u32)
  have hShl2 : (vAndOpc <<< 2#i32) = ok ⟨vAndOpc.bv <<< 2⟩ :=
    u32_shl_i32_ok vAndOpc 2#i32 (by decide) (by decide)
  rw [hShl2, bind_ok]
  let logU32 : Std.U32 := ((⟨w.bv >>> 30⟩ : Std.U32) &&& 3#u32) ||| ⟨vAndOpc.bv <<< 2⟩
  have hLogBv : logU32.bv = arm64LsScaleLog w.bv := rfl
  have hLogLt : logU32.val < 32 := by
    have hLt8 : arm64LsScaleLog w.bv < 8#32 := bv_ls_scale_log_lt_8 w.bv
    have hNat : (arm64LsScaleLog w.bv).toNat < 8 := by
      simpa [BitVec.lt_def] using hLt8
    change logU32.bv.toNat < 32
    rw [hLogBv]
    omega
  rw [u32_shl_u32_ok 1#u32 logU32 hLogLt]
  rfl

/-- `to_unsigned_offset` always succeeds, preserves `Rn`, `Rt`, `size`/`V`/`opc`,
    and `ls_scale`, places `imm12 & 0xfff` in bits `21..10`, and yields a valid
    ARM64 unsigned-offset load/store whenever `w` is a register-offset load/store. -/
theorem to_unsigned_offset_sound (w imm12 : Std.U32) :
    ∃ w' : Std.U32,
      to_unsigned_offset w imm12 = ok w' ∧
      arm64Rn w'.bv = arm64Rn w.bv ∧
      arm64Rd w'.bv = arm64Rd w.bv ∧
      arm64Imm12 w'.bv = (imm12.bv &&& 4095#32) ∧
      (w'.bv &&& 0xffc00000#32) = ((w.bv &&& 0xffc00000#32) ||| 0x01000000#32) ∧
      ls_scale w' = ls_scale w ∧
      (isArm64LsRegOffset w.bv = true → isArm64LsUnsignedOffset w'.bv = true) := by
  let w'Bv : BitVec 32 :=
    (((w.bv &&& 0xffc00000#32) ||| (1#32 <<< 24)) ||| ((imm12.bv &&& 4095#32) <<< 10)) |||
      (w.bv &&& 1023#32)
  let w' : Std.U32 := ⟨w'Bv⟩
  have hFields := bv_to_unsigned_offset_fields w.bv imm12.bv
  refine ⟨w', ?_, hFields.1, hFields.2.1, hFields.2.2.1, hFields.2.2.2.1, ?_, ?_⟩
  · unfold to_unsigned_offset
    have hShl24 : (1#u32 <<< 24#i32) = ok ⟨1#32 <<< 24⟩ :=
      u32_shl_i32_ok 1#u32 24#i32 (by decide) (by decide)
    have hShl10 : ((imm12 &&& 4095#u32) <<< 10#i32) = ok ⟨(imm12.bv &&& 4095#32) <<< 10⟩ :=
      u32_shl_i32_ok (imm12 &&& 4095#u32) 10#i32 (by decide) (by decide)
    simp only [lift, bind_ok, hShl24, hShl10]
    rfl
  · rw [ls_scale_sound w', ls_scale_sound w]
    change ok (⟨1#32 <<< (arm64LsScaleLog w'Bv).toNat⟩ : Std.U32) =
      ok (⟨1#32 <<< (arm64LsScaleLog w.bv).toNat⟩ : Std.U32)
    rw [hFields.2.2.2.2.1]
  · intro hReg
    simp only [isArm64LsRegOffset, beq_iff_eq] at hReg
    simp only [isArm64LsUnsignedOffset, beq_iff_eq]
    exact hFields.2.2.2.2.2 hReg

/-! ## Section 3: ARM64 `may_read` Conservative Register Classifier -/

/-- `may_read` always succeeds and matches its exact three-case specification:
    `false` for `b`/`b.cond`/`nop`/hint/`brk`, `r ≤ 7` for `bl`, and exact
    4-field register match for all other instructions. -/
theorem may_read_sound (w r : Std.U32) :
    may_read w r = ok
      (if isArm64NoGprRead w.bv then false
       else if isArm64Bl w.bv then decide (r.val ≤ 7)
       else arm64AnyRegFieldEq w.bv r.bv) := by
  unfold may_read
  simp only [lift, bind_ok]
  have hNoEq :
      (decide ((w &&& 4227858432#u32) = 335544320#u32) ||
        decide ((w &&& 4278190096#u32) = 1409286144#u32) ||
        decide ((w &&& 4294963231#u32) = 3573751839#u32) ||
        decide ((w &&& 4292870175#u32) = 3558866944#u32)) = isArm64NoGprRead w.bv := by
    simp only [isArm64NoGprRead, u32_eq_iff_bv_eq]
    rfl
  by_cases hNo : isArm64NoGprRead w.bv = true
  · simp only [hNo, ↓reduceIte, hNoEq]
  · simp only [hNo, hNoEq]
    by_cases hBl : isArm64Bl w.bv = true
    · have hBlU32 : (w &&& 4227858432#u32) = 2483027968#u32 := by
        apply u32_eq_of_bv_eq
        simpa [isArm64Bl] using hBl
      simp only [hBl, ↓reduceIte, hBlU32]
      rfl
    · have hNotBlU32 : (w &&& 4227858432#u32) ≠ 2483027968#u32 := by
        intro hEq
        apply hBl
        have := congrArg UScalar.bv hEq
        simpa [isArm64Bl] using this
      have hShr5 : (w >>> 5#i32) = ok ⟨w.bv >>> 5⟩ :=
        u32_shr_i32_ok w 5#i32 (by decide) (by decide)
      have hShr10 : (w >>> 10#i32) = ok ⟨w.bv >>> 10⟩ :=
        u32_shr_i32_ok w 10#i32 (by decide) (by decide)
      have hShr16 : (w >>> 16#i32) = ok ⟨w.bv >>> 16⟩ :=
        u32_shr_i32_ok w 16#i32 (by decide) (by decide)
      simp only [hBl, ↓reduceIte, hNotBlU32, hShr5, hShr10, hShr16, bind_ok]
      simp only [arm64AnyRegFieldEq, arm64Rd, arm64Rn, arm64Ra, arm64Rm, u32_eq_iff_bv_eq]
      rfl

/-! ## Section 4: ARM64 `to_add_sub_imm` Soundness -/

/-- Whenever `to_add_sub_imm w r` succeeds with `Some w'`:
    - `w` was an unshifted `ADD`/`ADDS`/`SUB`/`SUBS` (shifted-register),
    - `w'` is an `ADD`/`ADDS`/`SUB`/`SUBS` (immediate) with `imm12 = 0` and `sh = 0`,
    - `sf`, `op`, `S`, and `Rd` are preserved,
    - `Rn'` is never `31` (preventing `XZR` → `SP` miscompile),
    - `Rd` is never `31` when `S = 0`,
    - for non-commutative `SUB`/`SUBS`, `Rm = r` and `Rn' = Rn`. -/
theorem to_add_sub_imm_sound (w r w' : Std.U32)
    (hOk : to_add_sub_imm w r = ok (core.option.Option.Some w')) :
    (w.bv &&& 0x1f200000#32) = 0x0b000000#32 ∧
    (w.bv &&& 0x00c0fc00#32) = 0#32 ∧
    (w'.bv &&& 0x1ffffc00#32) = 0x11000000#32 ∧
    (w'.bv &&& 0xe0000000#32) = (w.bv &&& 0xe0000000#32) ∧
    arm64Rd w'.bv = arm64Rd w.bv ∧
    arm64Imm12 w'.bv = 0#32 ∧
    arm64Rn w'.bv ≠ 31#32 ∧
    ((w.bv &&& 0x20000000#32) = 0#32 → arm64Rd w'.bv ≠ 31#32) ∧
    ((w.bv &&& 0x40000000#32) ≠ 0#32 → arm64Rm w.bv = r.bv ∧ arm64Rn w'.bv = arm64Rn w.bv) := by
  unfold to_add_sub_imm at hOk
  simp only [lift, bind_ok] at hOk
  by_cases hValid :
      (decide ((w &&& 522190848#u32) = 184549376#u32) &&
        decide ((w &&& 12647424#u32) = 0#u32)) = true
  · simp only [hValid, ↓reduceIte] at hOk
    have hOpEq : (w.bv &&& 0x1f200000#32) = 0x0b000000#32 := by
      have h1 := (Bool.and_eq_true _ _).mp hValid
      have := congrArg UScalar.bv (of_decide_eq_true h1.1)
      simpa using this
    have hShiftZero : (w.bv &&& 0x00c0fc00#32) = 0#32 := by
      have h1 := (Bool.and_eq_true _ _).mp hValid
      have := congrArg UScalar.bv (of_decide_eq_true h1.2)
      simpa using this
    have hShr5 : (w >>> 5#i32) = ok ⟨w.bv >>> 5⟩ :=
      u32_shr_i32_ok w 5#i32 (by decide) (by decide)
    have hShr16 : (w >>> 16#i32) = ok ⟨w.bv >>> 16⟩ :=
      u32_shr_i32_ok w 16#i32 (by decide) (by decide)
    simp only [hShr5, hShr16, bind_ok] at hOk
    let rdU32 : Std.U32 := w &&& 31#u32
    let rnOrigU32 : Std.U32 := (⟨w.bv >>> 5⟩ : Std.U32) &&& 31#u32
    let rmU32 : Std.U32 := (⟨w.bv >>> 16⟩ : Std.U32) &&& 31#u32
    have hRegsLt := bv_reg5_lt_32 w.bv
    by_cases hRmEq : rmU32 = r
    · simp only [rmU32] at hRmEq
      simp only [hRmEq, ↓reduceIte, bind_ok] at hOk
      by_cases hBad :
          (decide (rnOrigU32 = r) || decide (rnOrigU32 = 31#u32) ||
            (decide (rdU32 = 31#u32) && decide ((w &&& 536870912#u32) = 0#u32))) = true
      · simp only [rdU32, rnOrigU32] at hBad
        simp only [hBad, ↓reduceIte] at hOk
        exact absurd (ok_val_inj hOk) (by simp)
      · simp only [rdU32, rnOrigU32] at hBad
        have hShl5 : (rnOrigU32 <<< 5#i32) = ok ⟨rnOrigU32.bv <<< 5⟩ :=
          u32_shl_i32_ok rnOrigU32 5#i32 (by decide) (by decide)
        simp only [rnOrigU32] at hShl5
        simp only [hBad, hShl5, bind_ok] at hOk
        have hEq := Option.some.inj (ok_val_inj hOk)
        have hFields := bv_to_add_sub_imm_fields w.bv rnOrigU32.bv hRegsLt.1
        have hW'Bv :
            w'.bv = (((w.bv &&& 0xe0000000#32) ||| 0x11000000#32) ||| (rnOrigU32.bv <<< 5)) |||
              (w.bv &&& 31#32) := by
          rw [← hEq]; rfl
        have hRnNot31 : rnOrigU32.bv ≠ 31#32 := by
          intro h31
          apply hBad
          have hU : rnOrigU32 = 31#u32 := u32_eq_of_bv_eq h31
          simp only [rnOrigU32] at hU
          simp [hU]
        have hRdNot31 : (w.bv &&& 0x20000000#32) = 0#32 → (w.bv &&& 31#32) ≠ 31#32 := by
          intro hS0 hRd31
          apply hBad
          have hRdU : (w &&& 31#u32) = 31#u32 := u32_eq_of_bv_eq hRd31
          have hS0U : (w &&& 536870912#u32) = 0#u32 := u32_eq_of_bv_eq hS0
          simp [hRdU, hS0U]
        refine ⟨hOpEq, hShiftZero, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
        · rw [hW'Bv]; exact hFields.1
        · rw [hW'Bv]; exact hFields.2.1
        · rw [hW'Bv]; exact hFields.2.2.1
        · rw [hW'Bv]; exact hFields.2.2.2.2
        · rw [hW'Bv, hFields.2.2.2.1]; exact hRnNot31
        · intro hS0; rw [hW'Bv, hFields.2.2.1]; exact hRdNot31 hS0
        · intro _
          exact ⟨congrArg UScalar.bv hRmEq, by rw [hW'Bv, hFields.2.2.2.1]; rfl⟩
    · simp only [rmU32] at hRmEq
      simp only [hRmEq, ↓reduceIte] at hOk
      by_cases hComm :
          (decide (rnOrigU32 = r) && decide ((w &&& 1073741824#u32) = 0#u32)) = true
      · simp only [rnOrigU32] at hComm
        simp only [hComm, ↓reduceIte, bind_ok] at hOk
        by_cases hBad :
            (decide (rmU32 = r) || decide (rmU32 = 31#u32) ||
              (decide (rdU32 = 31#u32) && decide ((w &&& 536870912#u32) = 0#u32))) = true
        · simp only [rdU32, rmU32] at hBad
          simp only [hBad, ↓reduceIte] at hOk
          exact absurd (ok_val_inj hOk) (by simp)
        · simp only [rdU32, rmU32] at hBad
          have hShl5 : (rmU32 <<< 5#i32) = ok ⟨rmU32.bv <<< 5⟩ :=
            u32_shl_i32_ok rmU32 5#i32 (by decide) (by decide)
          simp only [rmU32] at hShl5
          simp only [hBad, hShl5, bind_ok] at hOk
          have hEq := Option.some.inj (ok_val_inj hOk)
          have hFields := bv_to_add_sub_imm_fields w.bv rmU32.bv hRegsLt.2
          have hW'Bv :
              w'.bv = (((w.bv &&& 0xe0000000#32) ||| 0x11000000#32) ||| (rmU32.bv <<< 5)) |||
                (w.bv &&& 31#32) := by
            rw [← hEq]; rfl
          have hSubZero : (w.bv &&& 0x40000000#32) = 0#32 := by
            have h1 := (Bool.and_eq_true _ _).mp hComm
            have := congrArg UScalar.bv (of_decide_eq_true h1.2)
            simpa using this
          have hRnNot31 : rmU32.bv ≠ 31#32 := by
            intro h31
            apply hBad
            have hU : rmU32 = 31#u32 := u32_eq_of_bv_eq h31
            simp only [rmU32] at hU
            simp [hU]
          have hRdNot31 : (w.bv &&& 0x20000000#32) = 0#32 → (w.bv &&& 31#32) ≠ 31#32 := by
            intro hS0 hRd31
            apply hBad
            have hRdU : (w &&& 31#u32) = 31#u32 := u32_eq_of_bv_eq hRd31
            have hS0U : (w &&& 536870912#u32) = 0#u32 := u32_eq_of_bv_eq hS0
            simp [hRdU, hS0U]
          refine ⟨hOpEq, hShiftZero, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
          · rw [hW'Bv]; exact hFields.1
          · rw [hW'Bv]; exact hFields.2.1
          · rw [hW'Bv]; exact hFields.2.2.1
          · rw [hW'Bv]; exact hFields.2.2.2.2
          · rw [hW'Bv, hFields.2.2.2.1]; exact hRnNot31
          · intro hS0; rw [hW'Bv, hFields.2.2.1]; exact hRdNot31 hS0
          · intro hNeq; exact absurd hSubZero hNeq
      · simp only [rnOrigU32] at hComm
        simp only [hComm, Bool.false_eq_true, ↓reduceIte, bind_ok] at hOk
        exact absurd (ok_val_inj hOk) (by simp)
  · simp only [hValid] at hOk
    exact absurd (ok_val_inj hOk) (by simp)

/-! ## Section 5: x86-64 `is_rex_w`, `is_rip_modrm`, and `rip_disp_span` -/

/-- `is_rex_w` returns `true` iff `(b & 0xf8) == 0x48` (`0x48..=0x4f`). -/
theorem is_rex_w_sound (b : Std.U8) :
    is_rex_w b = ok (isX86RexW b.bv) := by
  unfold is_rex_w
  simp only [lift, bind_ok, isX86RexW]
  congr 1
  simp only [u8_eq_iff_bv_eq]
  rfl

/-- `is_rip_modrm` returns `true` iff `(b & 0xc7) == 0x05`
    (`mod = 00`, `r/m = 101`). -/
theorem is_rip_modrm_sound (b : Std.U8) :
    is_rip_modrm b = ok (isX86RipModrm b.bv) := by
  unfold is_rip_modrm
  simp only [lift, bind_ok, isX86RipModrm]
  congr 1
  simp only [u8_eq_iff_bv_eq]
  rfl

/-- Whenever `rip_disp_span dispOff prefixBytes codeLen` succeeds with
    `Some (startOff, endOff)`, the 4-byte RIP-relative displacement fits inside
    `[prefixBytes, codeLen]` with no arithmetic overflow (`startOff + 4 ≤ codeLen`). -/
theorem rip_disp_span_in_bounds
    (dispOff prefixBytes codeLen startOff endOff : Std.Usize)
    (hOk : rip_disp_span dispOff prefixBytes codeLen =
      ok (core.option.Option.Some (startOff, endOff))) :
    RipDispSpanValid dispOff prefixBytes codeLen startOff endOff := by
  unfold rip_disp_span at hOk
  obtain ⟨o, hAdd, hRest⟩ := rustm_bind_eq_ok hOk
  cases o with
  | none =>
    exact absurd (ok_val_inj hRest) (by simp)
  | some dispEnd =>
    by_cases hCond : (decide (dispEnd ≤ codeLen) && decide (dispOff ≥ prefixBytes)) = true
    · simp only [hCond, ↓reduceIte] at hRest
      have hPair := Option.some.inj (ok_val_inj hRest)
      rcases Prod.mk.inj hPair with ⟨rfl, rfl⟩
      have hBoth := (Bool.and_eq_true _ _).mp hCond
      have hLeCode : dispEnd.val ≤ codeLen.val := of_decide_eq_true hBoth.1
      have hGePrefix : prefixBytes.val ≤ dispOff.val := of_decide_eq_true hBoth.2
      have h4 : (4#usize : Std.Usize).val = 4 := by
        rcases System.Platform.numBits_eq with hBits | hBits <;> simp [UScalar.val, hBits]
      have hAddVal : dispEnd.val = dispOff.val + 4 := by
        have h := checked_add_usize_some hAdd
        omega
      exact ⟨rfl, hAddVal, hGePrefix, by omega⟩
    · simp only [hCond] at hRest
      exact absurd (ok_val_inj hRest) (by simp)

end BuriKernel.Verification.StencilExtract
