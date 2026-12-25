import BuriKernel.Verification.CodecsSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's LEB128 Varint & ZigZag Codec Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.codecs.*`), which is called directly by
`crates/middle/src/compiler/middle/ir/packed.rs`:

1. `zigzag_i64_encode_decode_roundtrip`: `decode_zigzag_i64 (encode_zigzag_i64 v) = ok v`
   for every 64-bit signed integer `v` (via `bv_decide`).
2. `zigzag_i64_decode_encode_roundtrip`: `encode_zigzag_i64 (decode_zigzag_i64 z) = ok z`
   for every 64-bit unsigned integer `z` (exact bijection via `bv_decide`).
3. `decode_leb128_u64_single_byte_prefix_free`: for every single-byte payload
   `b < 128` at `start` (followed by arbitrary trailing bytes in `buf`),
   `decode_leb128_u64 buf start = ok (some (b, start + 1))`.
4. `decode_leb128_u64_two_byte_prefix_free`: for every 2-byte canonical LEB128
   encoding `[low | 0x80, high]` (`low < 128`, `high < 128`) followed by
   arbitrary trailing bytes, `decode_leb128_u64` recovers `low | (high << 7)`
   and advances the cursor by exactly 2.
5. `decode_leb128_u64_rejects_overflow_10th_byte`: if 9 continuation bytes are
   followed by a 10th byte with payload `> 1` (exceeding 64 bits),
   `decode_leb128_u64` strictly returns `ok none` rather than silently
   truncating.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.codecs
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Codecs

private theorem uscalar_eq_of_bv_eq {ty : UScalarTy} {leftWord rightWord : UScalar ty}
    (hBv : leftWord.bv = rightWord.bv) : leftWord = rightWord := by
  cases leftWord; cases rightWord; simpa using hBv

private theorem iscalar_eq_of_bv_eq {ty : IScalarTy} {leftWord rightWord : IScalar ty}
    (hBv : leftWord.bv = rightWord.bv) : leftWord = rightWord := by
  cases leftWord; cases rightWord; simpa using hBv

private theorem bv64_zigzag_roundtrip (signedBits : BitVec 64) :
    let enc : BitVec 64 := (signedBits <<< 1) ^^^ (signedBits.sshiftRight 63)
    (enc >>> 1) ^^^ (0#64 - (enc &&& 1#64)) = signedBits := by
  bv_decide

private theorem bv64_zigzag_inverse (unsignedBits : BitVec 64) :
    let dec : BitVec 64 := (unsignedBits >>> 1) ^^^ (0#64 - (unsignedBits &&& 1#64))
    (dec <<< 1) ^^^ (dec.sshiftRight 63) = unsignedBits := by
  bv_decide

private theorem i64_shl_1 (word : Std.I64) :
    (word <<< 1#i32) = ok (IScalar.mk (ty := .I64) (word.bv <<< 1)) := by
  change IScalar.shiftLeft_IScalar word 1#i32 = _
  unfold IScalar.shiftLeft_IScalar IScalar.shiftLeft
  have h1Val : (1#i32 : Std.I32).val = 1 := by decide
  have h1Nat : (1#i32 : Std.I32).toNat = 1 := by decide
  simp only [h1Val, h1Nat, IScalarTy.numBits, show (1 : Int) ≥ 0 by omega,
    show (1 : Nat) < 64 by decide, ↓reduceIte]
  rfl

private theorem i64_ashr_63 (word : Std.I64) :
    (word >>> 63#i32) = ok (IScalar.mk (ty := .I64) (word.bv.sshiftRight 63)) := by
  change IScalar.shiftRight_IScalar word 63#i32 = _
  unfold IScalar.shiftRight_IScalar IScalar.shiftRight
  have h63Val : (63#i32 : Std.I32).val = 63 := by decide
  have h63Nat : (63#i32 : Std.I32).toNat = 63 := by decide
  simp only [h63Val, h63Nat, IScalarTy.numBits, show (63 : Int) ≥ 0 by omega,
    show (63 : Nat) < 64 by decide, ↓reduceIte]

private theorem u64_ushr_1 (word : Std.U64) :
    (word >>> 1#i32) = ok (UScalar.mk (ty := .U64) (word.bv >>> 1)) := by
  change UScalar.shiftRight_IScalar word 1#i32 = _
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have h1Val : (1#i32 : Std.I32).val = 1 := by decide
  have h1Nat : (1#i32 : Std.I32).toNat = 1 := by decide
  simp only [h1Val, h1Nat, UScalarTy.numBits, show (1 : Int) ≥ 0 by omega,
    show (1 : Nat) < 64 by decide, ↓reduceIte]
  rfl

private theorem iscalar_hcast_u64_bv (word : Std.I64) :
    (IScalar.hcast .U64 word).bv = word.bv := by
  change word.bv.signExtend 64 = word.bv
  simp

private theorem uscalar_hcast_i64_bv (word : Std.U64) :
    (UScalar.hcast .I64 word).bv = word.bv := by
  change BitVec.setWidth 64 word.bv = word.bv
  simp

/-- **ZigZag Encode-Decode Bijection (Left Inverse)**: Hax-extracted
    `codecs.decode_zigzag_i64` recovers every 64-bit signed integer `value`
    (including `i64::MIN` and `i64::MAX`) from `codecs.encode_zigzag_i64`. -/
theorem zigzag_i64_encode_decode_roundtrip (value : Std.I64) :
    (do
      let encoded ← encode_zigzag_i64 value
      decode_zigzag_i64 encoded) = ok value := by
  unfold encode_zigzag_i64 decode_zigzag_i64
  unfold core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64
  simp only [i64_shl_1, i64_ashr_63, lift, bind_ok, u64_ushr_1]
  apply congrArg ok
  apply iscalar_eq_of_bv_eq
  rw [uscalar_hcast_i64_bv]
  have hEncBv : U64.bv (IScalar.hcast .U64 (IScalar.mk (ty := .I64) (value.bv <<< 1 ^^^ value.bv.sshiftRight 63))) =
      value.bv <<< 1 ^^^ value.bv.sshiftRight 63 := iscalar_hcast_u64_bv _
  change (U64.bv (IScalar.hcast .U64 (IScalar.mk (ty := .I64) (value.bv <<< 1 ^^^ value.bv.sshiftRight 63))) >>> 1) ^^^
      (0#64 - (U64.bv (IScalar.hcast .U64 (IScalar.mk (ty := .I64) (value.bv <<< 1 ^^^ value.bv.sshiftRight 63))) &&& 1#64)) =
    value.bv
  rw [hEncBv]
  exact bv64_zigzag_roundtrip value.bv

/-- **ZigZag Decode-Encode Bijection (Right Inverse)**: Hax-extracted
    `codecs.encode_zigzag_i64` is the exact inverse of `codecs.decode_zigzag_i64`
    on every 64-bit unsigned integer `encoded`. -/
theorem zigzag_i64_decode_encode_roundtrip (encoded : Std.U64) :
    (do
      let decoded ← decode_zigzag_i64 encoded
      encode_zigzag_i64 decoded) = ok encoded := by
  unfold encode_zigzag_i64 decode_zigzag_i64
  unfold core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64
  simp only [u64_ushr_1, lift, bind_ok, i64_shl_1, i64_ashr_63]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  rw [iscalar_hcast_u64_bv]
  have hDecBv : (UScalar.hcast .I64 (UScalar.mk (ty := .U64) (encoded.bv >>> 1 ^^^ (0#64 - (encoded.bv &&& 1#64))))).bv =
      encoded.bv >>> 1 ^^^ (0#64 - (encoded.bv &&& 1#64)) := uscalar_hcast_i64_bv _
  change (IScalar.bv (UScalar.hcast .I64 (UScalar.mk (ty := .U64) (encoded.bv >>> 1 ^^^ (0#64 - (encoded.bv &&& 1#64))))) <<< 1) ^^^
      (IScalar.bv (UScalar.hcast .I64 (UScalar.mk (ty := .U64) (encoded.bv >>> 1 ^^^ (0#64 - (encoded.bv &&& 1#64)))))).sshiftRight 63 =
    encoded.bv
  rw [hDecBv]
  exact bv64_zigzag_inverse encoded.bv

private theorem slice_get_u8_at (buf : Slice Std.U8) (pos : Std.Usize)
    (hIn : pos.val < buf.val.length) :
    core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) buf pos =
      ok (some (buf.val[pos.val]'hIn)) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hLt : pos < Slice.len buf := by simpa [Slice.len] using hIn
  have hGetElem : buf[pos]? = some (buf.val[pos.val]'hIn) := by
    change buf.val[pos.val]? = some (buf.val[pos.val]'hIn)
    exact List.getElem?_eq_getElem hIn
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]

private theorem u64_shl_u32_zero (word : Std.U64) :
    (word <<< 0#u32) = ok word := by
  change UScalar.shiftLeft_UScalar word 0#u32 = _
  unfold UScalar.shiftLeft_UScalar
  have h0 : (0#u32 : Std.U32).val = 0 := by decide
  simp only [UScalar.shiftLeft, UScalarTy.numBits, h0, show (0 : Nat) < 64 by decide, ↓reduceIte]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  simp

private theorem u64_shl_u32_seven (word : Std.U64) :
    (word <<< 7#u32) = ok (UScalar.mk (ty := .U64) (word.bv <<< 7)) := by
  change UScalar.shiftLeft_UScalar word 7#u32 = _
  unfold UScalar.shiftLeft_UScalar
  have h7 : (7#u32 : Std.U32).val = 7 := by decide
  simp only [UScalar.shiftLeft, UScalarTy.numBits, h7, show (7 : Nat) < 64 by decide, ↓reduceIte]
  rfl

private theorem bv8_low7_id (byteBits : BitVec 8) (hLt : byteBits < 128#8) :
    (0#64 ||| BitVec.setWidth 64 (byteBits &&& 127#8)) = BitVec.setWidth 64 byteBits := by
  bv_decide

/-- **LEB128 Single-Byte Prefix-Free Decoding Theorem**: For any buffer whose
    byte at `start` has `byte < 128` (regardless of arbitrary trailing bytes),
    Hax-extracted `codecs.decode_leb128_u64` decodes `byte` and advances the
    cursor by 1. -/
theorem decode_leb128_u64_single_byte_prefix_free
    (buf : Slice Std.U8) (start : Std.Usize) (hIn : start.val < buf.val.length)
    (hSmall : (buf.val[start.val]'hIn) < 128#u8) :
    decode_leb128_u64 buf start =
      ok (some (UScalar.cast .U64 (buf.val[start.val]'hIn),
                UScalar.saturating_add start 1#usize)) := by
  unfold decode_leb128_u64 decode_leb128_u64_loop
  rw [loop]
  unfold decode_leb128_u64_loop.body
  dsimp only
  have h0Lt10 : (0#usize : Std.Usize) < 10#usize := by decide
  have h0Ne9 : (0#usize : Std.Usize) ≠ 9#usize := by decide
  simp only [h0Lt10, ↓reduceIte]
  rw [slice_get_u8_at buf start hIn, bind_ok]
  unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch
  unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch
  rw [bind_ok]
  dsimp only
  rw [saturating_add_usize_eq, bind_ok]
  simp only [lift, bind_ok, h0Ne9, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte,
    u64_shl_u32_zero, hSmall]
  apply congrArg ok
  apply congrArg some
  refine Prod.ext ?_ rfl
  apply uscalar_eq_of_bv_eq
  exact bv8_low7_id (buf.val[start.val]'hIn).bv hSmall

private theorem bv64_two_byte_leb128 (lowByte highByte : BitVec 8) :
    let p0 : BitVec 64 := BitVec.setWidth 64 (lowByte &&& 127#8)
    let p1 : BitVec 64 := BitVec.setWidth 64 (highByte &&& 127#8)
    ((0#64 ||| p0) ||| (p1 <<< 7)) = (p0 ||| (p1 <<< 7)) := by
  bv_decide

/-- **LEB128 Two-Byte Prefix-Free Decoding Theorem**: For any buffer with a
    continuation byte (`≥ 128`) at `start` and a terminating byte (`< 128`) at
    `start + 1` (followed by arbitrary trailing bytes), Hax-extracted
    `codecs.decode_leb128_u64` decodes `(b0 & 0x7f) | ((b1 & 0x7f) << 7)` and
    advances the cursor by 2. -/
theorem decode_leb128_u64_two_byte_prefix_free
    (buf : Slice Std.U8) (start : Std.Usize)
    (hIn0 : start.val < buf.val.length)
    (hIn1 : start.val + 1 < buf.val.length)
    (hCont0 : ¬ ((buf.val[start.val]'hIn0) < 128#u8))
    (hTerm1 : (buf.val[start.val + 1]'hIn1) < 128#u8) :
    let next1 := UScalar.saturating_add start 1#usize
    let next2 := UScalar.saturating_add next1 1#usize
    let p0 := UScalar.cast .U64 ((buf.val[start.val]'hIn0) &&& 127#u8)
    let p1 := UScalar.cast .U64 ((buf.val[start.val + 1]'hIn1) &&& 127#u8)
    decode_leb128_u64 buf start =
      ok (some (UScalar.mk (ty := .U64) (p0.bv ||| (p1.bv <<< 7)), next2)) := by
  have hStartLtMax : start.val < Usize.max := by
    have hLen := buf.property; omega
  have hNext1Val : (UScalar.saturating_add start 1#usize).val = start.val + 1 :=
    saturating_add_one_val start hStartLtMax
  have hIn1' : (UScalar.saturating_add start 1#usize).val < buf.val.length := by omega
  have hElem1Eq : buf.val[(UScalar.saturating_add start 1#usize).val]'hIn1' =
      buf.val[start.val + 1]'hIn1 := by
    simp [hNext1Val]
  unfold decode_leb128_u64 decode_leb128_u64_loop
  rw [loop]
  unfold decode_leb128_u64_loop.body
  dsimp only
  have h0Lt10 : (0#usize : Std.Usize) < 10#usize := by decide
  have h0Ne9 : (0#usize : Std.Usize) ≠ 9#usize := by decide
  have h1Lt10 : (1#usize : Std.Usize) < 10#usize := by decide
  have h1Ne9 : (1#usize : Std.Usize) ≠ 9#usize := by decide
  have hShift7 : core.num.U32.saturating_add 0#u32 7#u32 = ok 7#u32 := by
    unfold core.num.U32.saturating_add rust_primitives.arithmetic.saturating_add_u32
    apply congrArg ok
    apply UScalar.eq_of_val_eq
    change (BitVec.ofNat UScalarTy.U32.numBits
      (min (UScalar.max UScalarTy.U32) ((0#u32).val + (7#u32).val))).toNat = (7#u32).val
    rw [BitVec.toNat_ofNat]
    have h0 : (0#u32 : Std.U32).val = 0 := by decide
    have h7 : (7#u32 : Std.U32).val = 7 := by decide
    have hMax : UScalar.max UScalarTy.U32 = 4294967295 := by
      simp only [UScalar.max, UScalarTy.numBits]
      decide
    rw [h0, h7, hMax]
    decide
  have hCount1 : UScalar.saturating_add 0#usize 1#usize = 1#usize := by
    apply UScalar.eq_of_val_eq
    have h0LtMax : (0#usize : Std.Usize).val < Usize.max := by
      rcases System.Platform.numBits_eq with hBits | hBits <;>
        simp [Usize.max, Usize.numBits, hBits]
    have h1 := saturating_add_one_val 0#usize h0LtMax
    simpa using h1
  simp only [h0Lt10, ↓reduceIte]
  rw [slice_get_u8_at buf start hIn0, bind_ok]
  unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch
  unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch
  rw [bind_ok]
  dsimp only
  rw [saturating_add_usize_eq, bind_ok]
  simp only [lift, bind_ok, h0Ne9, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte,
    u64_shl_u32_zero, hCont0]
  rw [hShift7, bind_ok, saturating_add_usize_eq, bind_ok, hCount1, bind_ok]
  dsimp only
  rw [loop]
  dsimp only
  simp only [h1Lt10, ↓reduceIte]
  rw [slice_get_u8_at buf (UScalar.saturating_add start 1#usize) hIn1', hElem1Eq, bind_ok]
  dsimp only
  rw [bind_ok]
  dsimp only
  rw [saturating_add_usize_eq, bind_ok]
  simp only [bind_ok, h1Ne9, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte,
    u64_shl_u32_seven, hTerm1]
  apply congrArg ok
  apply congrArg some
  refine Prod.ext ?_ rfl
  apply uscalar_eq_of_bv_eq
  exact bv64_two_byte_leb128 (buf.val[start.val]'hIn0).bv (buf.val[start.val + 1]'hIn1).bv

/-- **LEB128 10th-Byte Overflow Rejection Theorem**: On the 10th byte
    (`count = 9`), any payload `> 1` overflows 64 bits and is strictly rejected
    with `ok none`. -/
theorem decode_leb128_u64_rejects_overflow_10th_byte
    (buf : Slice Std.U8) (accVal : Std.U64) (shift : Std.U32) (pos : Std.Usize)
    (hIn : pos.val < buf.val.length)
    (hOverflow : UScalar.cast .U64 ((buf.val[pos.val]'hIn) &&& 127#u8) > 1#u64) :
    decode_leb128_u64_loop buf accVal shift pos 9#usize = ok none := by
  unfold decode_leb128_u64_loop
  rw [loop]
  unfold decode_leb128_u64_loop.body
  dsimp only
  have h9Lt10 : (9#usize : Std.Usize) < 10#usize := by decide
  simp only [h9Lt10, ↓reduceIte, slice_get_u8_at buf pos hIn, bind_ok]
  unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch
  unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch
  simp only [bind_ok, lift, hOverflow, decide_true, Bool.true_and, ↓reduceIte]
  rw [saturating_add_usize_eq, bind_ok, bind_ok]

end BuriKernel.Verification.Codecs
