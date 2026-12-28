import BuriKernel.Verification.StencilAbiSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Stencil ABI Kernel

Every theorem below proves exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.stencil_abi.*`), called directly by
`crates/stencil/src/compiler/backend/stencil/{abi.rs, rtcall.rs}`:

1. `hole_name_code_bijection`: `encode_slot_code` and `decode_slot_code` form
   an exact bijection between `HoleSlot` and valid 64-bit slot codes, and no
   valid slot ever collides with `NO_SLOT`.
2. `classify_arg_slot_sound`: `max_int_args` returns 5 (SysV) or 7 (AAPCS64),
   and `classify_arg_slot` partitions every argument index into `Reg(i)` with
   `i < max_int_args` or `Stack(s)` with `s = arg_idx - max_int_args`.
3. `rt_slot_offset_sound`: whenever `rt_slot_offset scratch_base word_idx =
   ok (Some off)`, `off = scratch_base + word_idx * 8` with no `u32` overflow.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.stencil_abi

namespace BuriKernel.Verification.StencilAbi

private theorem uscalar_eq_of_bv_eq {ty : UScalarTy} {a b : UScalar ty}
    (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simp at h; subst h; rfl

/-! ## Shift & Bit-Vector Helper Lemmas -/

private theorem u64_shl_ok (x : Std.U64) (s : Std.I32) (hs0 : 0 ≤ s.val) (hs64 : s.val < 64) :
    (x <<< s) = ok ⟨x.bv <<< s.val.toNat⟩ := by
  change UScalar.shiftLeft_IScalar x s = ok ⟨x.bv <<< s.val.toNat⟩
  unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
  simp [hs0, hs64, BitVec.shiftLeft_eq]

private theorem u64_shr_ok (x : Std.U64) (s : Std.I32) (hs0 : 0 ≤ s.val) (hs64 : s.val < 64) :
    (x >>> s) = ok ⟨x.bv >>> s.val.toNat⟩ := by
  change UScalar.shiftRight_IScalar x s = ok ⟨x.bv >>> s.val.toNat⟩
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  simp [hs0, hs64, BitVec.ushiftRight_eq]

private theorem return_shape_byte_roundtrip (ret : ReturnShape) :
    ∃ b : Std.U8,
      ReturnShape.as_byte ret = ok b ∧
      ReturnShape.from_byte b = ok (core.option.Option.Some ret) := by
  cases ret <;> refine ⟨_, rfl, rfl⟩

private theorem return_shape_from_byte_sound (b : Std.U8) (ret : ReturnShape)
    (h : ReturnShape.from_byte b = ok (core.option.Option.Some ret)) :
    ReturnShape.as_byte ret = ok b := by
  unfold ReturnShape.from_byte at h
  split at h <;> simp only [ok.injEq, Option.some.injEq] at h <;>
    (try cases h) <;> rfl

private theorem bv64_pack_u16_roundtrip (c : BitVec 64) (x : BitVec 16)
    (hc : c = 2#64 ∨ c = 3#64) :
    (((c <<< 56) ||| BitVec.setWidth 64 x) >>> 56) = c ∧
    (((c <<< 56) ||| BitVec.setWidth 64 x) &&& 72057594037927935#64) = BitVec.setWidth 64 x ∧
    (((c <<< 56) ||| BitVec.setWidth 64 x) &&& 72057594037927935#64) ≤ 65535#64 ∧
    BitVec.setWidth 16 (((c <<< 56) ||| BitVec.setWidth 64 x) &&& 72057594037927935#64) = x ∧
    ((c <<< 56) ||| BitVec.setWidth 64 x) ≠ 0xffffffffffffffff#64 := by
  rcases hc with rfl | rfl <;> bv_decide

private theorem bv64_pack_rt_roundtrip (ints floats : BitVec 16) (retb : BitVec 8) :
    ((((6#64 <<< 56) |||
        (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
          (BitVec.setWidth 64 retb))) >>> 56) = 6#64) ∧
    (((((6#64 <<< 56) |||
        (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
          (BitVec.setWidth 64 retb))) &&& 72057594037927935#64) >>> 48) = 0#64) ∧
    ((((((6#64 <<< 56) |||
        (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
          (BitVec.setWidth 64 retb))) &&& 72057594037927935#64) >>> 8) &&& 255#64) = 0#64) ∧
    (BitVec.setWidth 16
      (((((6#64 <<< 56) |||
          (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
            (BitVec.setWidth 64 retb))) &&& 72057594037927935#64) >>> 32) &&& 65535#64) = ints) ∧
    (BitVec.setWidth 16
      (((((6#64 <<< 56) |||
          (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
            (BitVec.setWidth 64 retb))) &&& 72057594037927935#64) >>> 16) &&& 65535#64) = floats) ∧
    (BitVec.setWidth 8
      ((((6#64 <<< 56) |||
          (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
            (BitVec.setWidth 64 retb))) &&& 72057594037927935#64) &&& 255#64) = retb) ∧
    (((6#64 <<< 56) |||
        (((BitVec.setWidth 64 ints) <<< 32) ||| ((BitVec.setWidth 64 floats) <<< 16) |||
          (BitVec.setWidth 64 retb))) ≠ 0xffffffffffffffff#64) := by
  bv_decide

private theorem bv64_unpack_u16_reconstruct (code : BitVec 64) (c : BitVec 64)
    (hClass : (code >>> 56) = c)
    (hPay : (code &&& 72057594037927935#64) ≤ 65535#64) :
    ((c <<< 56) ||| BitVec.setWidth 64 (BitVec.setWidth 16 (code &&& 72057594037927935#64))) =
      code := by
  bv_decide

private theorem bv64_unpack_const_reconstruct (code c p : BitVec 64)
    (hClass : (code >>> 56) = c)
    (hPay : (code &&& 72057594037927935#64) = p) :
    ((c <<< 56) ||| p) = code := by
  bv_decide

private theorem bv64_unpack_rt_reconstruct (code : BitVec 64)
    (hClass : (code >>> 56) = 6#64)
    (hHi : ((code &&& 72057594037927935#64) >>> 48) = 0#64)
    (hMid : (((code &&& 72057594037927935#64) >>> 8) &&& 255#64) = 0#64) :
    ((6#64 <<< 56) |||
      (((BitVec.setWidth 64 (BitVec.setWidth 16 (((code &&& 72057594037927935#64) >>> 32) &&& 65535#64))) <<< 32) |||
       ((BitVec.setWidth 64 (BitVec.setWidth 16 (((code &&& 72057594037927935#64) >>> 16) &&& 65535#64))) <<< 16) |||
       (BitVec.setWidth 64 (BitVec.setWidth 8 ((code &&& 72057594037927935#64) &&& 255#64))))) =
      code := by
  bv_decide

private theorem u64_from_u16_eq (x : Std.U16) :
    core.U64.Insts.CoreConvertFromU16.from x = ok ⟨BitVec.setWidth 64 x.bv⟩ := by
  rfl

private theorem u64_from_u8_eq (x : Std.U8) :
    core.U64.Insts.CoreConvertFromU8.from x = ok ⟨BitVec.setWidth 64 x.bv⟩ := by
  rfl

private theorem u64_cast_u16_bv (x : Std.U64) :
    (UScalar.cast .U16 x).bv = BitVec.setWidth 16 x.bv := by
  apply BitVec.eq_of_toNat_eq
  change (BitVec.ofNat 16 x.bv.toNat).toNat = (BitVec.setWidth 16 x.bv).toNat
  simp [BitVec.toNat_setWidth]

private theorem u64_cast_u8_bv (x : Std.U64) :
    (UScalar.cast .U8 x).bv = BitVec.setWidth 8 x.bv := by
  apply BitVec.eq_of_toNat_eq
  change (BitVec.ofNat 8 x.bv.toNat).toNat = (BitVec.setWidth 8 x.bv).toNat
  simp [BitVec.toNat_setWidth]

/-! ## Headline Theorems -/

/-- **Headline StencilAbi Theorem 1**: `encode_slot_code` and `decode_slot_code`
    form an exact bijection between `HoleSlot` and valid 64-bit slot codes, and
    no valid `HoleSlot` ever collides with `NO_SLOT`. -/
theorem hole_name_code_bijection :
    (∀ slot : HoleSlot,
      ∃ code : Std.U64,
        encode_slot_code slot = ok code ∧
        code ≠ NO_SLOT ∧
        decode_slot_code code = ok (core.option.Option.Some slot)) ∧
    (∀ (code : Std.U64) (slot : HoleSlot),
      decode_slot_code code = ok (core.option.Option.Some slot) →
      encode_slot_code slot = ok code) ∧
    decode_slot_code NO_SLOT = ok core.option.Option.None := by
  have hShl56 : ∀ x : Std.U64, (x <<< 56#i32) = ok ⟨x.bv <<< 56⟩ := fun x =>
    u64_shl_ok x 56#i32 (by decide) (by decide)
  have hShl32 : ∀ x : Std.U64, (x <<< 32#i32) = ok ⟨x.bv <<< 32⟩ := fun x =>
    u64_shl_ok x 32#i32 (by decide) (by decide)
  have hShl16 : ∀ x : Std.U64, (x <<< 16#i32) = ok ⟨x.bv <<< 16⟩ := fun x =>
    u64_shl_ok x 16#i32 (by decide) (by decide)
  have hShr56 : ∀ x : Std.U64, (x >>> 56#i32) = ok ⟨x.bv >>> 56⟩ := fun x =>
    u64_shr_ok x 56#i32 (by decide) (by decide)
  have hShr48 : ∀ x : Std.U64, (x >>> 48#i32) = ok ⟨x.bv >>> 48⟩ := fun x =>
    u64_shr_ok x 48#i32 (by decide) (by decide)
  have hShr32 : ∀ x : Std.U64, (x >>> 32#i32) = ok ⟨x.bv >>> 32⟩ := fun x =>
    u64_shr_ok x 32#i32 (by decide) (by decide)
  have hShr16 : ∀ x : Std.U64, (x >>> 16#i32) = ok ⟨x.bv >>> 16⟩ := fun x =>
    u64_shr_ok x 16#i32 (by decide) (by decide)
  have hShr8 : ∀ x : Std.U64, (x >>> 8#i32) = ok ⟨x.bv >>> 8⟩ := fun x =>
    u64_shr_ok x 8#i32 (by decide) (by decide)
  refine ⟨?_, ?_, ?_⟩
  · -- Part 1: ∀ slot, encode succeeds, ≠ NO_SLOT, and decode recovers slot.
    intro slot
    cases slot with
    | LitA => exact ⟨⟨(1#64 <<< 56) ||| 0#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitB => exact ⟨⟨(1#64 <<< 56) ||| 1#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitC => exact ⟨⟨(1#64 <<< 56) ||| 2#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitD => exact ⟨⟨(1#64 <<< 56) ||| 3#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitE => exact ⟨⟨(1#64 <<< 56) ||| 4#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitN => exact ⟨⟨(1#64 <<< 56) ||| 5#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitP => exact ⟨⟨(1#64 <<< 56) ||| 6#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | LitQ => exact ⟨⟨(1#64 <<< 56) ||| 7#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | WordK => exact ⟨⟨(4#64 <<< 56) ||| 0#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | WordM => exact ⟨⟨(4#64 <<< 56) ||| 1#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | WordR => exact ⟨⟨(4#64 <<< 56) ||| 2#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | JumpCont => exact ⟨⟨(5#64 <<< 56) ||| 0#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | JumpCont0 => exact ⟨⟨(5#64 <<< 56) ||| 1#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | JumpT => exact ⟨⟨(5#64 <<< 56) ||| 2#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | JumpF => exact ⟨⟨(5#64 <<< 56) ||| 3#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | JumpCallee => exact ⟨⟨(5#64 <<< 56) ||| 4#64⟩, by simp only [encode_slot_code, bind_ok, hShl56]; rfl, by unfold NO_SLOT; decide, by unfold decode_slot_code; rw [hShr56]; simp only [lift, bind_ok]; rfl⟩
    | RtIntSlot i =>
      have hPack := bv64_pack_u16_roundtrip 2#64 i.bv (Or.inl rfl)
      let code : Std.U64 := ⟨(2#64 <<< 56) ||| BitVec.setWidth 64 i.bv⟩
      refine ⟨code, ?_, ?_, ?_⟩
      · simp only [encode_slot_code, u64_from_u16_eq, bind_ok, hShl56]
        rfl
      · intro hEq
        unfold NO_SLOT at hEq
        exact hPack.2.2.2.2 (congrArg UScalar.bv hEq)
      · unfold decode_slot_code
        rw [hShr56, bind_ok]
        simp only [lift, bind_ok]
        have hCls : (⟨code.bv >>> 56⟩ : Std.U64) = 2#u64 := uscalar_eq_of_bv_eq hPack.1
        have hLe : (code &&& 72057594037927935#u64) ≤ 65535#u64 := hPack.2.2.1
        have hCast : UScalar.cast .U16 (code &&& 72057594037927935#u64) = i := by
          apply uscalar_eq_of_bv_eq
          rw [u64_cast_u16_bv]
          exact hPack.2.2.2.1
        rw [hCls]
        simp only [ite_eq_left_iff.mpr (fun h => absurd hLe h), hCast]
        rfl
    | RtFloatSlot i =>
      have hPack := bv64_pack_u16_roundtrip 3#64 i.bv (Or.inr rfl)
      let code : Std.U64 := ⟨(3#64 <<< 56) ||| BitVec.setWidth 64 i.bv⟩
      refine ⟨code, ?_, ?_, ?_⟩
      · simp only [encode_slot_code, u64_from_u16_eq, bind_ok, hShl56]
        rfl
      · intro hEq
        unfold NO_SLOT at hEq
        exact hPack.2.2.2.2 (congrArg UScalar.bv hEq)
      · unfold decode_slot_code
        rw [hShr56, bind_ok]
        simp only [lift, bind_ok]
        have hCls : (⟨code.bv >>> 56⟩ : Std.U64) = 3#u64 := uscalar_eq_of_bv_eq hPack.1
        have hLe : (code &&& 72057594037927935#u64) ≤ 65535#u64 := hPack.2.2.1
        have hCast : UScalar.cast .U16 (code &&& 72057594037927935#u64) = i := by
          apply uscalar_eq_of_bv_eq
          rw [u64_cast_u16_bv]
          exact hPack.2.2.2.1
        rw [hCls]
        simp only [ite_eq_left_iff.mpr (fun h => absurd hLe h), hCast]
        rfl
    | JumpRt ints floats ret =>
      obtain ⟨retb, hAsByte, hFromByte⟩ := return_shape_byte_roundtrip ret
      have hPack := bv64_pack_rt_roundtrip ints.bv floats.bv retb.bv
      let payload : BitVec 64 :=
        ((BitVec.setWidth 64 ints.bv) <<< 32) ||| ((BitVec.setWidth 64 floats.bv) <<< 16) |||
          (BitVec.setWidth 64 retb.bv)
      let code : Std.U64 := ⟨(6#64 <<< 56) ||| payload⟩
      refine ⟨code, ?_, ?_, ?_⟩
      · simp only [encode_slot_code, u64_from_u16_eq, hShl32, hShl16, lift, hAsByte, u64_from_u8_eq,
          bind_ok, hShl56]
        rfl
      · intro hEq
        unfold NO_SLOT at hEq
        exact hPack.2.2.2.2.2.2 (congrArg UScalar.bv hEq)
      · unfold decode_slot_code
        rw [hShr56, bind_ok]
        simp only [lift, bind_ok]
        have hCls : (⟨code.bv >>> 56⟩ : Std.U64) = 6#u64 := uscalar_eq_of_bv_eq hPack.1
        rw [hCls]
        simp only [hShr48, hShr8, bind_ok]
        have hHi : (⟨(code &&& 72057594037927935#u64).bv >>> 48⟩ : Std.U64) = 0#u64 :=
          uscalar_eq_of_bv_eq hPack.2.1
        have hMid : ((⟨(code &&& 72057594037927935#u64).bv >>> 8⟩ : Std.U64) &&& 255#u64) = 0#u64 :=
          uscalar_eq_of_bv_eq hPack.2.2.1
        rw [hHi, hMid]
        simp only [bne_self_eq_false, Bool.or_self, Bool.false_eq_true, ↓reduceIte,
          hShr32, hShr16, bind_ok]
        have hIntsEq :
            UScalar.cast .U16
              ((⟨(code &&& 72057594037927935#u64).bv >>> 32⟩ : Std.U64) &&& 65535#u64) = ints := by
          apply uscalar_eq_of_bv_eq
          rw [u64_cast_u16_bv]
          exact hPack.2.2.2.1
        have hFloatsEq :
            UScalar.cast .U16
              ((⟨(code &&& 72057594037927935#u64).bv >>> 16⟩ : Std.U64) &&& 65535#u64) = floats := by
          apply uscalar_eq_of_bv_eq
          rw [u64_cast_u16_bv]
          exact hPack.2.2.2.2.1
        have hRetEq :
            UScalar.cast .U8 ((code &&& 72057594037927935#u64) &&& 255#u64) = retb := by
          apply uscalar_eq_of_bv_eq
          rw [u64_cast_u8_bv]
          exact hPack.2.2.2.2.2.1
        rw [hIntsEq, hFloatsEq, hRetEq, hFromByte, bind_ok]
        rfl
  · -- Part 2: ∀ code slot, decode code = Some slot → encode slot = code.
    intro code slot hDec
    unfold decode_slot_code at hDec
    rw [hShr56, bind_ok] at hDec
    simp only [lift, bind_ok] at hDec
    split at hDec
    · rename_i hCls1
      have hClsBv : code.bv >>> 56 = 1#64 := congrArg UScalar.bv hCls1
      split at hDec <;>
        (try simp only [ok.injEq, Option.some.injEq] at hDec) <;>
        (try contradiction) <;>
        (rename_i hPay; subst hDec;
          simp only [encode_slot_code, bind_ok, hShl56];
          exact congrArg ok (uscalar_eq_of_bv_eq (bv64_unpack_const_reconstruct code.bv 1#64 _
            hClsBv (congrArg UScalar.bv hPay))))
    · rename_i hCls2
      have hClsBv : code.bv >>> 56 = 2#64 := congrArg UScalar.bv hCls2
      split at hDec
      · rename_i hPayLe
        simp only [ok.injEq, Option.some.injEq] at hDec
        subst hDec
        simp only [encode_slot_code, u64_from_u16_eq, bind_ok, hShl56]
        apply congrArg ok
        apply uscalar_eq_of_bv_eq
        simp only [UScalar.bv_or, u64_cast_u16_bv]
        exact bv64_unpack_u16_reconstruct code.bv 2#64 hClsBv hPayLe
      · simp at hDec
    · rename_i hCls3
      have hClsBv : code.bv >>> 56 = 3#64 := congrArg UScalar.bv hCls3
      split at hDec
      · rename_i hPayLe
        simp only [ok.injEq, Option.some.injEq] at hDec
        subst hDec
        simp only [encode_slot_code, u64_from_u16_eq, bind_ok, hShl56]
        apply congrArg ok
        apply uscalar_eq_of_bv_eq
        simp only [UScalar.bv_or, u64_cast_u16_bv]
        exact bv64_unpack_u16_reconstruct code.bv 3#64 hClsBv hPayLe
      · simp at hDec
    · rename_i hCls4
      have hClsBv : code.bv >>> 56 = 4#64 := congrArg UScalar.bv hCls4
      split at hDec <;>
        (try simp only [ok.injEq, Option.some.injEq] at hDec) <;>
        (try contradiction) <;>
        (rename_i hPay; subst hDec;
          simp only [encode_slot_code, bind_ok, hShl56];
          exact congrArg ok (uscalar_eq_of_bv_eq (bv64_unpack_const_reconstruct code.bv 4#64 _
            hClsBv (congrArg UScalar.bv hPay))))
    · rename_i hCls5
      have hClsBv : code.bv >>> 56 = 5#64 := congrArg UScalar.bv hCls5
      split at hDec <;>
        (try simp only [ok.injEq, Option.some.injEq] at hDec) <;>
        (try contradiction) <;>
        (rename_i hPay; subst hDec;
          simp only [encode_slot_code, bind_ok, hShl56];
          exact congrArg ok (uscalar_eq_of_bv_eq (bv64_unpack_const_reconstruct code.bv 5#64 _
            hClsBv (congrArg UScalar.bv hPay))))
    · rename_i hCls6
      have hClsBv : code.bv >>> 56 = 6#64 := congrArg UScalar.bv hCls6
      rw [hShr48, bind_ok, hShr8, bind_ok] at hDec
      split at hDec
      · simp at hDec
      · rename_i hClean
        simp only [Bool.or_eq_true, bne_iff_ne, ne_eq, not_or, not_not] at hClean
        have hHiBv : ((code.bv &&& 72057594037927935#64) >>> 48) = 0#64 :=
          congrArg UScalar.bv hClean.1
        have hMidBv : (((code.bv &&& 72057594037927935#64) >>> 8) &&& 255#64) = 0#64 :=
          congrArg UScalar.bv hClean.2
        rw [hShr32, bind_ok, hShr16, bind_ok] at hDec
        have ⟨optRet, hRet⟩ : ∃ optRet, ReturnShape.from_byte
            (UScalar.cast .U8 ((code &&& 72057594037927935#u64) &&& 255#u64)) = ok optRet := by
          unfold ReturnShape.from_byte
          split <;> exact ⟨_, rfl⟩
        rw [hRet, bind_ok] at hDec
        cases optRet with
        | none => simp only [ok.injEq] at hDec; cases hDec
        | some ret =>
          simp only [ok.injEq, Option.some.injEq] at hDec
          subst hDec
          have hAsByte := return_shape_from_byte_sound _ ret hRet
          simp only [encode_slot_code, u64_from_u16_eq, hShl32, hShl16, lift, hAsByte,
            u64_from_u8_eq, bind_ok, hShl56]
          apply congrArg ok
          apply uscalar_eq_of_bv_eq
          simp only [UScalar.bv_or, u64_cast_u16_bv, u64_cast_u8_bv]
          exact bv64_unpack_rt_reconstruct code.bv hClsBv hHiBv hMidBv
    · simp only [ok.injEq] at hDec; cases hDec
  · -- Part 3: decode NO_SLOT = None.
    unfold decode_slot_code NO_SLOT
    rw [hShr56]
    simp only [lift, bind_ok]
    rfl

/-- **Headline StencilAbi Theorem 2**: `max_int_args` returns 5 for SysV
    x86-64 and 7 for AAPCS64, and `classify_arg_slot` partitions every
    argument index into `Reg(i)` (`i < max_int_args`) or `Stack(s)`
    (`s = arg_idx - max_int_args`). -/
theorem classify_arg_slot_sound (arg_idx : Std.Usize) (is_x86_64 : Bool) :
    ∃ slot : ArgSlot,
      classify_arg_slot arg_idx is_x86_64 = ok slot ∧
      ArgSlotSpec arg_idx is_x86_64 slot := by
  unfold classify_arg_slot max_int_args ArgSlotSpec maxIntArgsVal
  cases is_x86_64
  · -- AAPCS64: limit = 7
    simp only [Bool.false_eq_true, ↓reduceIte, bind_ok]
    have hLimVal : AAPCS64_REGISTER_CAPACITY.val = 7 := by
      unfold AAPCS64_REGISTER_CAPACITY
      decide
    by_cases hLt : arg_idx < AAPCS64_REGISTER_CAPACITY
    · refine ⟨ArgSlot.Reg arg_idx, by simp [hLt], rfl, ?_⟩
      change arg_idx.val < AAPCS64_REGISTER_CAPACITY.val at hLt
      omega
    · have hWrapSub : core.num.Usize.wrapping_sub arg_idx AAPCS64_REGISTER_CAPACITY =
          ok ⟨arg_idx.bv - AAPCS64_REGISTER_CAPACITY.bv⟩ := rfl
      refine ⟨ArgSlot.Stack ⟨arg_idx.bv - AAPCS64_REGISTER_CAPACITY.bv⟩,
        by simp [hLt, hWrapSub, bind_ok], ?_, ?_⟩
      · change ¬ (arg_idx.val < AAPCS64_REGISTER_CAPACITY.val) at hLt
        omega
      · change ¬ (arg_idx.val < AAPCS64_REGISTER_CAPACITY.val) at hLt
        change (arg_idx.bv - AAPCS64_REGISTER_CAPACITY.bv).toNat = arg_idx.val - 7
        rw [BitVec.toNat_sub_of_le]
        · change arg_idx.val - AAPCS64_REGISTER_CAPACITY.val = arg_idx.val - 7
          rw [hLimVal]
        · change AAPCS64_REGISTER_CAPACITY.val ≤ arg_idx.val; omega
  · -- SysV x86-64: limit = 5
    simp only [↓reduceIte, bind_ok]
    have hLimVal : SYSV_REGISTER_CAPACITY.val = 5 := by
      unfold SYSV_REGISTER_CAPACITY
      decide
    by_cases hLt : arg_idx < SYSV_REGISTER_CAPACITY
    · refine ⟨ArgSlot.Reg arg_idx, by simp [hLt], rfl, ?_⟩
      change arg_idx.val < SYSV_REGISTER_CAPACITY.val at hLt
      omega
    · have hWrapSub : core.num.Usize.wrapping_sub arg_idx SYSV_REGISTER_CAPACITY =
          ok ⟨arg_idx.bv - SYSV_REGISTER_CAPACITY.bv⟩ := rfl
      refine ⟨ArgSlot.Stack ⟨arg_idx.bv - SYSV_REGISTER_CAPACITY.bv⟩,
        by simp [hLt, hWrapSub, bind_ok], ?_, ?_⟩
      · change ¬ (arg_idx.val < SYSV_REGISTER_CAPACITY.val) at hLt
        omega
      · change ¬ (arg_idx.val < SYSV_REGISTER_CAPACITY.val) at hLt
        change (arg_idx.bv - SYSV_REGISTER_CAPACITY.bv).toNat = arg_idx.val - 5
        rw [BitVec.toNat_sub_of_le]
        · change arg_idx.val - SYSV_REGISTER_CAPACITY.val = arg_idx.val - 5
          rw [hLimVal]
        · change SYSV_REGISTER_CAPACITY.val ≤ arg_idx.val; omega

/-- **Headline StencilAbi Theorem 3**: `rt_slot_offset` computes
    `scratch_base + word_idx * 8` with zero `u32` overflow. -/
theorem rt_slot_offset_sound (scratch_base word_idx off : Std.U32)
    (hOk : rt_slot_offset scratch_base word_idx = ok (core.option.Option.Some off)) :
    RtSlotOffsetSpec scratch_base word_idx off := by
  unfold rt_slot_offset at hOk
  have hDiv : (core.num.U32.MAX / 8#u32) = ok (536870911#u32) := by
    unfold core.num.U32.MAX
    rfl
  rw [hDiv, bind_ok] at hOk
  split at hOk
  · simp at hOk
  · rename_i hWordLe
    have hWrapMul : core.num.U32.wrapping_mul word_idx 8#u32 = ok ⟨word_idx.bv * 8#32⟩ := rfl
    rw [hWrapMul, bind_ok] at hOk
    let bytes : Std.U32 := ⟨word_idx.bv * 8#32⟩
    have hWrapSub : core.num.U32.wrapping_sub core.num.U32.MAX bytes =
        ok ⟨core.num.U32.MAX.bv - bytes.bv⟩ := rfl
    rw [hWrapSub, bind_ok] at hOk
    split at hOk
    · simp at hOk
    · rename_i hBaseLe
      have hWrapAdd : core.num.U32.wrapping_add scratch_base bytes =
          ok ⟨scratch_base.bv + bytes.bv⟩ := rfl
      rw [hWrapAdd, bind_ok, ok.injEq, Option.some.injEq] at hOk
      subst hOk
      have hWordBound : word_idx.bv.toNat ≤ 536870911 := by
        change ¬ (536870911 < word_idx.bv.toNat) at hWordLe
        omega
      have hBytesVal : bytes.val = word_idx.val * 8 := by
        change (word_idx.bv * 8#32).toNat = word_idx.bv.toNat * 8
        rw [BitVec.toNat_mul]
        have h8 : (8#32 : BitVec 32).toNat = 8 := rfl
        rw [h8]
        exact Nat.mod_eq_of_lt (by omega)
      have hMaxVal : core.num.U32.MAX.bv.toNat = 2 ^ 32 - 1 := rfl
      have hRemVal : (⟨core.num.U32.MAX.bv - bytes.bv⟩ : Std.U32).val =
          (2 ^ 32 - 1) - bytes.val := by
        change (core.num.U32.MAX.bv - bytes.bv).toNat = _
        rw [BitVec.toNat_sub_of_le]
        · rw [hMaxVal]; rfl
        · have hLt := bytes.bv.isLt
          change bytes.bv.toNat ≤ core.num.U32.MAX.bv.toNat
          rw [hMaxVal]; omega
      have hNoOverflow : scratch_base.bv.toNat + bytes.bv.toNat < 2 ^ 32 := by
        change ¬ ((⟨core.num.U32.MAX.bv - bytes.bv⟩ : Std.U32).val < scratch_base.val) at hBaseLe
        change scratch_base.val + bytes.val < 2 ^ 32
        have hBytesBound : bytes.val < 2 ^ 32 := bytes.bv.isLt
        omega
      unfold RtSlotOffsetSpec
      change (scratch_base.bv + bytes.bv).toNat = scratch_base.val + word_idx.val * 8
      rw [BitVec.toNat_add, Nat.mod_eq_of_lt hNoOverflow]
      change scratch_base.val + bytes.val = scratch_base.val + word_idx.val * 8
      rw [hBytesVal]

end BuriKernel.Verification.StencilAbi
