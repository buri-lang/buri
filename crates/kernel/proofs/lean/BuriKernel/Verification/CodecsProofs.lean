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
  unfold decode_leb128_u64 decode_leb128_u64_step
  have h0Lt10 : (0#usize : Std.Usize) < 10#usize := by decide
  have h0Ne9 : (0#usize : Std.Usize) ≠ 9#usize := by decide
  simp only [h0Lt10, ↓reduceIte]
  rw [slice_get_u8_at buf start hIn, bind_ok]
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
  unfold decode_leb128_u64 decode_leb128_u64_step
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
  dsimp only
  rw [saturating_add_usize_eq, bind_ok]
  simp only [lift, bind_ok, h0Ne9, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte,
    u64_shl_u32_zero, hCont0]
  rw [hShift7, bind_ok, saturating_add_usize_eq, bind_ok, hCount1]
  unfold decode_leb128_u64_step
  simp only [h1Lt10, ↓reduceIte]
  rw [slice_get_u8_at buf (UScalar.saturating_add start 1#usize) hIn1', hElem1Eq, bind_ok]
  dsimp only
  rw [saturating_add_usize_eq, bind_ok]
  simp only [lift, bind_ok, h1Ne9, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte,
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
    decode_leb128_u64_step buf pos accVal shift 9#usize = ok none := by
  unfold decode_leb128_u64_step
  have h9Lt10 : (9#usize : Std.Usize) < 10#usize := by decide
  simp only [h9Lt10, ↓reduceIte, slice_get_u8_at buf pos hIn, bind_ok]
  rw [saturating_add_usize_eq, bind_ok]
  simp only [lift, bind_ok, hOverflow, decide_true, Bool.true_and, ↓reduceIte]

private theorem ok_prod_inj {α β : Type _} {leftPair rightPair : α × β}
    (hEq : (ok leftPair : RustM (α × β)) = ok rightPair) :
    leftPair = rightPair := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem u64_ushr_7 (word : Std.U64) :
    (word >>> 7#i32) = ok (UScalar.mk (ty := .U64) (word.bv >>> 7)) := by
  change UScalar.shiftRight_IScalar word 7#i32 = _
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have h7Val : (7#i32 : Std.I32).val = 7 := by decide
  have h7Nat : (7#i32 : Std.I32).toNat = 7 := by decide
  simp only [h7Val, h7Nat, UScalarTy.numBits, show (7 : Int) ≥ 0 by omega,
    show (7 : Nat) < 64 by decide, ↓reduceIte]
  rfl

private theorem u64_shl_u32 (word : Std.U64) (shift : Std.U32) (hLt : shift.val < 64) :
    (word <<< shift) = ok (UScalar.mk (ty := .U64) (word.bv <<< shift.val)) := by
  change UScalar.shiftLeft_UScalar word shift = _
  unfold UScalar.shiftLeft_UScalar UScalar.shiftLeft
  simp only [UScalarTy.numBits, hLt, ↓reduceIte]
  rfl

private theorem u32_saturating_add_7 (shift : Std.U32) (hLt : shift.val < 100) :
    ∃ nextShift : Std.U32,
      core.num.U32.saturating_add shift 7#u32 = ok nextShift ∧
      nextShift.val = shift.val + 7 := by
  unfold core.num.U32.saturating_add rust_primitives.arithmetic.saturating_add_u32
  refine ⟨UScalar.saturating_add shift 7#u32, rfl, ?_⟩
  have h7 : (7#u32 : Std.U32).val = 7 := by decide
  have hMax : UScalar.max UScalarTy.U32 = 4294967295 := by
    simp only [UScalar.max, UScalarTy.numBits]; decide
  change (BitVec.ofNat UScalarTy.U32.numBits
    (min (UScalar.max UScalarTy.U32) (shift.val + (7#u32).val))).toNat = shift.val + 7
  rw [BitVec.toNat_ofNat, h7, hMax, Nat.min_eq_right (by omega)]
  simp only [UScalarTy.numBits]
  exact Nat.mod_eq_of_lt (by omega)

private theorem bv64_or_eq_add_of_and_zero (x y : BitVec 64) (h : x &&& y = 0#64) :
    (x ||| y) = x + y := by
  bv_decide

private theorem bv64_or_shl_toNat (a p : BitVec 64) (s : Nat)
    (_hs : s < 64) (ha : a.toNat < 2 ^ s) (hSum : a.toNat + p.toNat * 2 ^ s < 2 ^ 64) :
    (a ||| (p <<< s)).toNat = a.toNat + p.toNat * 2 ^ s := by
  have hAndZero : a &&& (p <<< s) = 0#64 := by
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_zero]
    by_cases hLtS : i < s
    · rw [BitVec.getLsbD_shiftLeft]
      have hNotLe : ¬ (s ≤ i) := by omega
      simp [hNotLe]
    · have hALt : a.toNat < 2 ^ i :=
        Nat.lt_of_lt_of_le ha (Nat.pow_le_pow_right (by omega) (by omega))
      have hABit : a.getLsbD i = false := by
        change a.toNat.testBit i = false
        exact Nat.testBit_lt_two_pow hALt
      simp [hABit]
  rw [bv64_or_eq_add_of_and_zero a (p <<< s) hAndZero]
  rw [BitVec.toNat_add, BitVec.toNat_shiftLeft]
  have hShlEq : p.toNat <<< s = p.toNat * 2 ^ s := Nat.shiftLeft_eq p.toNat s
  have hPLt : p.toNat * 2 ^ s < 2 ^ 64 := by omega
  rw [hShlEq, Nat.mod_eq_of_lt hPLt, Nat.mod_eq_of_lt hSum]

private theorem u64_low7_cast_val (value : Std.U64) :
    (UScalar.cast .U8 (value &&& 127#u64)).val = value.val % 128 := by
  have h127 : (127#u64 : Std.U64).val = 2 ^ 7 - 1 := by decide
  have hAnd : (value &&& 127#u64).val = value.val % 128 := by
    have h1 : (value &&& 127#u64).val = value.val &&& (127#u64 : Std.U64).val :=
      BitVec.toNat_and value.bv (127#u64 : Std.U64).bv
    rw [h1, h127, Nat.and_two_pow_sub_one_eq_mod]
  change (BitVec.setWidth 8 (value &&& 127#u64).bv).toNat = value.val % 128
  rw [BitVec.toNat_setWidth]
  change (value &&& 127#u64).val % 256 = value.val % 128
  rw [hAnd, Nat.mod_eq_of_lt (by omega)]

private theorem u8_or_128_val (b : Std.U8) (hLt : b.val < 128) :
    (b ||| 128#u8).val = b.val + 128 := by
  have hBv : ∀ x : BitVec 8, x.toNat < 128 → (x ||| 128#8) = x + 128#8 := by
    intro x hx
    have hLtBv : x < 128#8 := by
      rw [BitVec.lt_def]
      simpa using hx
    revert hLtBv
    bv_decide
  have hEq := hBv b.bv hLt
  change (b.bv ||| 128#8).toNat = b.val + 128
  rw [hEq, BitVec.toNat_add]
  have h128Nat : (128#8 : BitVec 8).toNat = 128 := by decide
  have hBvVal : b.bv.toNat = b.val := rfl
  rw [h128Nat, hBvVal, Nat.mod_eq_of_lt (by omega)]

private theorem u8_and_127_val (b : Std.U8) :
    (b &&& 127#u8).val = b.val % 128 := by
  have h127 : (127#u8 : Std.U8).val = 2 ^ 7 - 1 := by decide
  have h1 : (b &&& 127#u8).val = b.val &&& (127#u8 : Std.U8).val :=
    BitVec.toNat_and b.bv (127#u8 : Std.U8).bv
  rw [h1, h127, Nat.and_two_pow_sub_one_eq_mod]

private theorem u8_cast_u64_val (b : Std.U8) :
    (UScalar.cast .U64 b).val = b.val := by
  change (BitVec.setWidth 64 b.bv).toNat = b.val
  rw [BitVec.toNat_setWidth]
  have hBound := b.hBounds
  simp only [UScalarTy.numBits] at hBound
  change b.val % 2 ^ 64 = b.val
  exact Nat.mod_eq_of_lt (by omega)

private theorem array10_len (a : Array Std.U8 10#usize) : a.val.length = 10 := by
  have := a.property
  have h10 : (10#usize : Std.Usize).val = 10 := by decide
  omega

private theorem array10_write_slot_bind {α : Type _} {n : Std.Usize}
    (buf : Array Std.U8 n) (idx : Std.Usize) (byteVal : Std.U8)
    (hIn : idx.val < n.val) (k : Array Std.U8 n → RustM α) :
    ∃ buf1 : Array Std.U8 n,
      (do
        let (s, as_mut_slice_back) ← core.array.Array.as_mut_slice buf
        let (o, get_mut_back) ←
          core.slice.Slice.get_mut (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT
            Std.U8) s idx
        let buf1 ←
          match o with
          | core.option.Option.None =>
            ok (as_mut_slice_back (get_mut_back core.option.Option.None))
          | core.option.Option.Some _ =>
            ok (as_mut_slice_back (get_mut_back (core.option.Option.Some byteVal)))
        k buf1) = k buf1 ∧
      buf1.val = buf.val.set idx.val byteVal := by
  have hLenN : buf.val.length = n.val := buf.property
  have hSliceVal : (Array.to_slice buf).val = buf.val := by simp [Array.to_slice]
  refine ⟨Array.from_slice buf ((Array.to_slice buf).set idx byteVal), ?_, ?_⟩
  · simp only [core.array.Array.as_mut_slice, rust_primitives.slice.array_as_mut_slice,
      Array.to_slice_mut, bind_ok,
      core.slice.Slice.get_mut, core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get_mut,
      rust_primitives.slice.slice_length, rust_primitives.slice.slice_index_mut,
      Slice.index_mut_usize, Slice.index_usize]
    simp [hIn]
  · have hSetVal : ((Array.to_slice buf).set idx byteVal).val = buf.val.set idx.val byteVal := by
      rw [Slice.set_val_eq, hSliceVal]
    have hSetLen : ((Array.to_slice buf).set idx byteVal).val.length = n.val := by
      simp [hSetVal, hLenN]
    rw [Array.from_slice_val buf _ hSetLen, hSetVal]

private theorem usize_lt_max_of_lt_10 (n : Std.Usize) (h : n.val < 10) : n.val < Usize.max := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, Usize.numBits, hBits] <;> omega

private theorem encode_leb128_u64_loop_spec :
    ∀ (rem : Nat) (value : Std.U64) (buf : Array Std.U8 10#usize) (len : Std.Usize),
      len.val ≤ 9 →
      9 - len.val = rem →
      ∃ (remVal : Std.U64) (outBuf : Array Std.U8 10#usize) (outLen : Std.Usize),
        encode_leb128_u64_loop value buf len = ok (remVal, outBuf, outLen) ∧
        len.val ≤ outLen.val ∧
        outLen.val ≤ 9 ∧
        (∀ j, j < len.val → outBuf.val[j]? = buf.val[j]?) ∧
        (∀ j, len.val ≤ j → j < outLen.val →
          ∃ b : Std.U8, outBuf.val[j]? = some b ∧
            b.val = ((value.val / 2 ^ (7 * (j - len.val))) % 128) + 128) ∧
        remVal.val = value.val / 2 ^ (7 * (outLen.val - len.val)) ∧
        (remVal.val < 128 ∨ outLen.val = 9) := by
  intro rem
  induction rem with
  | zero =>
    intro value buf len hLenLe hRem
    have hLenEq9 : len.val = 9 := by omega
    unfold encode_leb128_u64_loop
    rw [loop]
    unfold encode_leb128_u64_loop.body
    dsimp only
    have hNotLt9 : ¬ (len < 9#usize) := by
      change ¬ (len.bv < (9#usize : Std.Usize).bv)
      rw [BitVec.lt_def]
      have h9 : (9#usize : Std.Usize).val = 9 := by decide
      change ¬ (len.val < (9#usize : Std.Usize).val)
      omega
    simp only [hNotLt9, decide_false, Bool.and_false, Bool.false_eq_true, ↓reduceIte, bind_ok]
    refine ⟨value, buf, len, rfl, Nat.le_refl _, hLenLe, fun _ _ => rfl,
      fun _ hGe hLt => by omega, by simp, Or.inr hLenEq9⟩
  | succ prevRem ih =>
    intro value buf len hLenLe hRem
    have hLenLt9 : len.val < 9 := by omega
    by_cases hGe128 : 128 ≤ value.val
    · have hGeU64 : value ≥ 128#u64 := by
        change (128#u64 : Std.U64).bv ≤ value.bv
        rw [BitVec.le_def]
        have h128 : (128#u64 : Std.U64).val = 128 := by decide
        change (128#u64 : Std.U64).val ≤ value.val
        omega
      have hLt9 : len < 9#usize := by
        change len.bv < (9#usize : Std.Usize).bv
        rw [BitVec.lt_def]
        have h9 : (9#usize : Std.Usize).val = 9 := by decide
        change len.val < (9#usize : Std.Usize).val
        omega
      set lowByte : Std.U8 := UScalar.cast .U8 (value &&& 127#u64) ||| 128#u8
      have hLowVal : lowByte.val = (value.val % 128) + 128 := by
        have hCastLt : (UScalar.cast .U8 (value &&& 127#u64)).val < 128 := by
          rw [u64_low7_cast_val]; omega
        rw [u8_or_128_val _ hCastLt, u64_low7_cast_val]
      have h10 : (10#usize : Std.Usize).val = 10 := by decide
      obtain ⟨buf1, hWriteBind, hBuf1Val⟩ :=
        array10_write_slot_bind buf len lowByte (by omega)
          (fun b1 => do
            let value1 ← value >>> 7#i32
            let len1 ← core.num.Usize.saturating_add len 1#usize
            ok (ControlFlow.cont (value1, b1, len1) :
              ControlFlow (Std.U64 × _ × Std.Usize)
                (Std.U64 × _ × Std.Usize)))
      set value1 : Std.U64 := UScalar.mk (ty := .U64) (value.bv >>> 7)
      set len1 : Std.Usize := UScalar.saturating_add len 1#usize
      have hBodyEq :
          encode_leb128_u64_loop.body value buf len =
            ok (ControlFlow.cont (value1, buf1, len1)) := by
        unfold encode_leb128_u64_loop.body
        simp only [hGeU64, hLt9, decide_true, Bool.and_true, ↓reduceIte, lift, bind_ok]
        exact hWriteBind.trans (by rw [u64_ushr_7, bind_ok, saturating_add_usize_eq, bind_ok])
      unfold encode_leb128_u64_loop
      rw [loop]
      dsimp only
      rw [hBodyEq, bind_ok]
      dsimp only
      have hLen1Val : len1.val = len.val + 1 :=
        saturating_add_one_val len (usize_lt_max_of_lt_10 len (by omega))
      have hVal1 : value1.val = value.val / 128 := by
        change (value.bv >>> 7).toNat = value.val / 128
        rw [BitVec.toNat_ushiftRight]
        exact Nat.shiftRight_eq_div_pow value.val 7
      obtain ⟨remVal, outBuf, outLen, hRecEq, hLeOut, hOutLe9, hPres, hBytes, hRemVal, hStop⟩ :=
        ih value1 buf1 len1 (by omega) (by omega)
      refine ⟨remVal, outBuf, outLen, hRecEq, by omega, hOutLe9, ?_, ?_, ?_, hStop⟩
      · intro j hJ
        have hPresJ := hPres j (by omega)
        rw [hPresJ, hBuf1Val, List.getElem?_set_ne (by omega)]
      · intro j hGe hLt
        by_cases hEqLen : j = len.val
        · subst hEqLen
          have hPresJ := hPres len.val (by omega)
          have hBufLen : buf.val.length = 10 := array10_len buf
          refine ⟨lowByte, ?_, ?_⟩
          · rw [hPresJ, hBuf1Val, List.getElem?_set_self (by omega)]
          · simp [hLowVal]
        · obtain ⟨b, hBAt, hBVal⟩ := hBytes j (by omega) hLt
          refine ⟨b, hBAt, ?_⟩
          rw [hBVal, hVal1, Nat.div_div_eq_div_mul]
          have hPow : 128 * 2 ^ (7 * (j - len1.val)) = 2 ^ (7 * (j - len.val)) := by
            have hExp : 7 * (j - len.val) = 7 + 7 * (j - len1.val) := by omega
            rw [hExp, Nat.pow_add]
          rw [hPow]
      · rw [hRemVal, hVal1, Nat.div_div_eq_div_mul]
        have hPow : 128 * 2 ^ (7 * (outLen.val - len1.val)) = 2 ^ (7 * (outLen.val - len.val)) := by
          have hExp : 7 * (outLen.val - len.val) = 7 + 7 * (outLen.val - len1.val) := by omega
          rw [hExp, Nat.pow_add]
        rw [hPow]
    · unfold encode_leb128_u64_loop
      rw [loop]
      unfold encode_leb128_u64_loop.body
      dsimp only
      have hNotGe : ¬ (value ≥ 128#u64) := by
        change ¬ ((128#u64 : Std.U64).bv ≤ value.bv)
        rw [BitVec.le_def]
        have h128 : (128#u64 : Std.U64).val = 128 := by decide
        change ¬ ((128#u64 : Std.U64).val ≤ value.val)
        omega
      simp only [hNotGe, decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte, bind_ok]
      refine ⟨value, buf, len, rfl, Nat.le_refl _, hLenLe, fun _ _ => rfl,
        fun _ hGe hLt => by omega, by simp, Or.inl (by omega)⟩

private theorem encode_leb128_u64_spec
    (value : Std.U64) (encodedBuf : Array Std.U8 10#usize) (encodedLen : Std.Usize)
    (hEnc : encode_leb128_u64 value = ok (encodedBuf, encodedLen)) :
    1 ≤ encodedLen.val ∧ encodedLen.val ≤ 10 ∧
    (∀ j, j < encodedLen.val - 1 →
      ∃ b : Std.U8, encodedBuf.val[j]? = some b ∧
        b.val = ((value.val / 2 ^ (7 * j)) % 128) + 128) ∧
    (∃ b : Std.U8, encodedBuf.val[encodedLen.val - 1]? = some b ∧
      b.val = value.val / 2 ^ (7 * (encodedLen.val - 1))) ∧
    value.val / 2 ^ (7 * (encodedLen.val - 1)) < 128 := by
  unfold encode_leb128_u64 at hEnc
  obtain ⟨initBuf, _, hAfterInit⟩ := rustm_bind_eq_ok hEnc
  obtain ⟨remVal, buf1, len, hLoopEq, _, hLenLe9, _, hBytes, hRemVal, hStop⟩ :=
    encode_leb128_u64_loop_spec 9 value initBuf 0#usize (by decide) (by decide)
  rw [hLoopEq, bind_ok] at hAfterInit
  have hRemLt128 : remVal.val < 128 := by
    rcases hStop with hLt | hEq9
    · exact hLt
    · have hValBound := value.hBounds
      simp only [UScalarTy.numBits] at hValBound
      rw [hRemVal, hEq9]
      simp only [show (0#usize : Std.Usize).val = 0 by decide, Nat.sub_zero]
      have hPow63 : 2 ^ (7 * 9) = 9223372036854775808 := by decide
      omega
  set lastByte : Std.U8 := UScalar.cast .U8 (remVal &&& 127#u64)
  have hLastByteVal : lastByte.val = remVal.val := by
    rw [u64_low7_cast_val, Nat.mod_eq_of_lt hRemLt128]
  have h10 : (10#usize : Std.Usize).val = 10 := by decide
  obtain ⟨buf2, hWriteBind, hBuf2Val⟩ :=
    array10_write_slot_bind buf1 len lastByte (by omega)
      (fun b2 => do
        let len1 ← core.num.Usize.saturating_add len 1#usize
        ok (b2, len1))
  simp only [lift, bind_ok] at hAfterInit
  have hAfterWrite :
      (do
        let len1 ← core.num.Usize.saturating_add len 1#usize
        ok (buf2, len1)) = ok (encodedBuf, encodedLen) :=
    hWriteBind.symm.trans hAfterInit
  rw [saturating_add_usize_eq, bind_ok] at hAfterWrite
  rcases Prod.mk.inj (ok_prod_inj hAfterWrite) with ⟨hBufEq, hLenEq⟩
  subst hBufEq; subst hLenEq
  have hLen1Val : (UScalar.saturating_add len 1#usize).val = len.val + 1 :=
    saturating_add_one_val len (usize_lt_max_of_lt_10 len (by omega))
  have h0Val : (0#usize : Std.Usize).val = 0 := by decide
  have hBuf1Len : buf1.val.length = 10 := array10_len buf1
  refine ⟨by omega, by omega, ?_, ?_, ?_⟩
  · intro j hJ
    have hJLt : j < len.val := by omega
    obtain ⟨b, hBAt, hBVal⟩ := hBytes j (by omega) hJLt
    simp only [h0Val, Nat.sub_zero] at hBVal
    refine ⟨b, ?_, hBVal⟩
    rw [hBuf2Val, List.getElem?_set_ne (by omega)]
    exact hBAt
  · have hSub : (UScalar.saturating_add len 1#usize).val - 1 = len.val := by omega
    refine ⟨lastByte, ?_, ?_⟩
    · rw [hSub, hBuf2Val, List.getElem?_set_self (by omega)]
    · rw [hSub, hLastByteVal, hRemVal, h0Val, Nat.sub_zero]
  · have hSub : (UScalar.saturating_add len 1#usize).val - 1 = len.val := by omega
    rw [hSub]
    simpa [h0Val] using hRemVal ▸ hRemLt128

private theorem decode_leb128_u64_step_roundtrip
    (value : Std.U64) (buf : Slice Std.U8) (start : Std.Usize)
    (encodedBuf : Array Std.U8 10#usize) (encodedLen : Std.Usize)
    (hLenLo : 1 ≤ encodedLen.val) (hLenHi : encodedLen.val ≤ 10)
    (hCont : ∀ j, j < encodedLen.val - 1 →
      ∃ b : Std.U8, encodedBuf.val[j]? = some b ∧
        b.val = ((value.val / 2 ^ (7 * j)) % 128) + 128)
    (hTerm : ∃ b : Std.U8, encodedBuf.val[encodedLen.val - 1]? = some b ∧
      b.val = value.val / 2 ^ (7 * (encodedLen.val - 1)))
    (hTermLt : value.val / 2 ^ (7 * (encodedLen.val - 1)) < 128)
    (hFits : start.val + encodedLen.val ≤ buf.val.length)
    (hSliceEq : ∀ j, j < encodedLen.val → buf.val[start.val + j]? = encodedBuf.val[j]?) :
    ∀ (rem : Nat) (pos : Std.Usize) (accVal : Std.U64) (shift : Std.U32) (count : Std.Usize),
      1 ≤ rem →
      encodedLen.val - count.val = rem →
      pos.val = start.val + count.val →
      shift.val = 7 * count.val →
      accVal.val = value.val % 2 ^ (7 * count.val) →
      ∃ nextPos : Std.Usize,
        decode_leb128_u64_step buf pos accVal shift count = ok (some (value, nextPos)) ∧
        nextPos.val = start.val + encodedLen.val := by
  intro rem
  induction rem with
  | zero => intro _ _ _ _ hGe; omega
  | succ prevRem ih =>
    intro pos accVal shift count _ hRem hPos hShift hAcc
    have hCountLtLen : count.val < encodedLen.val := by omega
    have hCountLt10 : count.val < 10 := by omega
    have hCountUsizeLt10 : count < 10#usize := by
      change count.bv < (10#usize : Std.Usize).bv
      rw [BitVec.lt_def]
      have h10 : (10#usize : Std.Usize).val = 10 := by decide
      change count.val < (10#usize : Std.Usize).val
      omega
    have hPosIn : pos.val < buf.val.length := by omega
    have hPosLtMax : pos.val < Usize.max := by
      have hBufMax := buf.property; omega
    have hNextPosVal : (UScalar.saturating_add pos 1#usize).val = pos.val + 1 :=
      saturating_add_one_val pos hPosLtMax
    unfold decode_leb128_u64_step
    simp only [hCountUsizeLt10, ↓reduceIte]
    rw [slice_get_u8_at buf pos hPosIn, bind_ok]
    dsimp only
    rw [saturating_add_usize_eq, bind_ok]
    simp only [lift, bind_ok]
    set byte : Std.U8 := buf.val[pos.val]'hPosIn
    have hByteOpt : encodedBuf.val[count.val]? = some byte := by
      have hAt := hSliceEq count.val hCountLtLen
      rw [← hPos, List.getElem?_eq_getElem hPosIn] at hAt
      exact hAt.symm
    set payload : Std.U64 := UScalar.cast .U64 (byte &&& 127#u8)
    have hPayloadVal : payload.val = byte.val % 128 := by
      rw [u8_cast_u64_val, u8_and_127_val]
    have hNotOverflow : ¬ (count = 9#usize ∧ payload > 1#u64) := by
      rintro ⟨hC9, hGt1⟩
      have hC9Val : count.val = 9 := by
        have := congrArg UScalar.val hC9
        have h9 : (9#usize : Std.Usize).val = 9 := by decide
        omega
      have hLen10 : encodedLen.val = 10 := by omega
      obtain ⟨termByte, hTermAt, hTermVal⟩ := hTerm
      have hByteIsTerm : byte = termByte := by
        have h1 : encodedBuf.val[9]? = some byte := by simpa [hC9Val] using hByteOpt
        have h2 : encodedBuf.val[9]? = some termByte := by simpa [hLen10] using hTermAt
        rw [h1] at h2
        exact Option.some.inj h2
      have hByteVal : byte.val = value.val / 2 ^ 63 := by
        rw [hByteIsTerm, hTermVal, hLen10]
      have hValBound := value.hBounds
      simp only [UScalarTy.numBits] at hValBound
      have hPow63 : 2 ^ 63 = 9223372036854775808 := by decide
      have hPayLe1 : payload.val ≤ 1 := by omega
      have hGtNat : 1 < payload.val := by
        change (1#u64 : Std.U64).bv < payload.bv at hGt1
        rw [BitVec.lt_def] at hGt1
        have h1 : (1#u64 : Std.U64).val = 1 := by decide
        change (1#u64 : Std.U64).val < payload.val at hGt1
        omega
      omega
    have hGuardFalse : ((decide (count = 9#usize)) && (decide (payload > 1#u64))) = false := by
      rw [Bool.and_eq_false_iff]
      by_cases hC9 : count = 9#usize
      · right
        have hNotGt : ¬ (payload > 1#u64) := fun h => hNotOverflow ⟨hC9, h⟩
        simp [hNotGt]
      · left; simp [hC9]
    have hDropIf :
        ∀ (c : Bool) (t e : RustM (core.option.Option (Std.U64 × Std.Usize))),
          c = false → (if c = true then t else e) = e := by
      intro c t e hC; simp [hC]
    rw [hDropIf _ _ _ hGuardFalse]
    rw [u64_shl_u32 payload shift (by omega), bind_ok]
    set nextVal : Std.U64 := accVal ||| UScalar.mk (ty := .U64) (payload.bv <<< shift.val)
    have hAccLtPow : accVal.val < 2 ^ shift.val := by
      rw [hAcc, hShift]
      exact Nat.mod_lt _ (Nat.two_pow_pos _)
    cases prevRem with
    | zero =>
      have hCountLast : count.val = encodedLen.val - 1 := by omega
      obtain ⟨termByte, hTermAt, hTermVal⟩ := hTerm
      have hByteIsTerm : byte = termByte := by
        rw [hCountLast] at hByteOpt
        rw [hByteOpt] at hTermAt
        exact Option.some.inj hTermAt
      have hByteVal : byte.val = value.val / 2 ^ (7 * count.val) := by
        rw [hByteIsTerm, hTermVal, hCountLast]
      have hByteLt128 : byte.val < 128 := by
        rw [hByteVal, hCountLast]; exact hTermLt
      have hPayEqDiv : payload.val = value.val / 2 ^ (7 * count.val) := by
        rw [hPayloadVal, hByteVal, Nat.mod_eq_of_lt (by omega)]
      have hByteLtU8 : byte < 128#u8 := by
        change byte.bv < (128#u8 : Std.U8).bv
        rw [BitVec.lt_def]
        have h128 : (128#u8 : Std.U8).val = 128 := by decide
        change byte.val < (128#u8 : Std.U8).val
        omega
      simp only [hByteLtU8, ↓reduceIte]
      have hNextValEq : nextVal = value := by
        apply UScalar.eq_of_val_eq
        have hValLt64 : value.val < 2 ^ 64 := by
          have := value.hBounds
          simp only [UScalarTy.numBits] at this
          exact this
        have hSum : accVal.val + payload.val * 2 ^ shift.val = value.val := by
          rw [hAcc, hPayEqDiv, hShift]
          have hDivMod := Nat.div_add_mod value.val (2 ^ (7 * count.val))
          rw [Nat.mul_comm (2 ^ (7 * count.val))] at hDivMod
          omega
        change (accVal.bv ||| (payload.bv <<< shift.val)).toNat = value.val
        have hSumBv : accVal.bv.toNat + payload.bv.toNat * 2 ^ shift.val < 2 ^ 64 := by
          change accVal.val + payload.val * 2 ^ shift.val < 2 ^ 64
          omega
        rw [bv64_or_shl_toNat accVal.bv payload.bv shift.val (by omega) hAccLtPow hSumBv]
        exact hSum
      refine ⟨UScalar.saturating_add pos 1#usize, ?_, by omega⟩
      rw [hNextValEq]
    | succ prevPrevRem =>
      have hCountNotLast : count.val < encodedLen.val - 1 := by omega
      obtain ⟨contByte, hContAt, hContVal⟩ := hCont count.val hCountNotLast
      have hByteIsCont : byte = contByte := by
        rw [hByteOpt] at hContAt
        exact Option.some.inj hContAt
      have hByteVal : byte.val = ((value.val / 2 ^ (7 * count.val)) % 128) + 128 := by
        rw [hByteIsCont]; exact hContVal
      have hPayEq : payload.val = (value.val / 2 ^ (7 * count.val)) % 128 := by
        rw [hPayloadVal, hByteVal, Nat.add_mod_right, Nat.mod_mod]
      have hNotLt128 : ¬ (byte < 128#u8) := by
        change ¬ (byte.bv < (128#u8 : Std.U8).bv)
        rw [BitVec.lt_def]
        have h128 : (128#u8 : Std.U8).val = 128 := by decide
        change ¬ (byte.val < (128#u8 : Std.U8).val)
        omega
      simp only [hNotLt128, ↓reduceIte]
      obtain ⟨nextShift, hShiftEq, hNextShiftVal⟩ := u32_saturating_add_7 shift (by omega)
      rw [hShiftEq, bind_ok, saturating_add_usize_eq, bind_ok]
      have hNextCountVal : (UScalar.saturating_add count 1#usize).val = count.val + 1 :=
        saturating_add_one_val count (usize_lt_max_of_lt_10 count (by omega))
      have hNextValMod : nextVal.val = value.val % 2 ^ (7 * (count.val + 1)) := by
        have hExp : 7 * (count.val + 1) = 7 * count.val + 7 := by omega
        have hPowAdd : 2 ^ (7 * (count.val + 1)) = 2 ^ (7 * count.val) * 128 := by
          rw [hExp, Nat.pow_add]
        have hNextLt64 : 2 ^ (7 * (count.val + 1)) ≤ 2 ^ 64 :=
          Nat.pow_le_pow_right (by omega) (by omega)
        have hSumEq : accVal.val + payload.val * 2 ^ shift.val = value.val % 2 ^ (7 * (count.val + 1)) := by
          rw [hAcc, hPayEq, hShift, hPowAdd, Nat.mod_mul,
            Nat.mul_comm (value.val / 2 ^ (7 * count.val) % 128)]
        have hSumLt64 : accVal.val + payload.val * 2 ^ shift.val < 2 ^ 64 := by
          rw [hSumEq]
          exact Nat.lt_of_lt_of_le (Nat.mod_lt _ (Nat.two_pow_pos _)) hNextLt64
        change (accVal.bv ||| (payload.bv <<< shift.val)).toNat = value.val % 2 ^ (7 * (count.val + 1))
        rw [bv64_or_shl_toNat accVal.bv payload.bv shift.val (by omega) hAccLtPow hSumLt64]
        exact hSumEq
      exact ih (UScalar.saturating_add pos 1#usize) nextVal nextShift
        (UScalar.saturating_add count 1#usize) (by omega) (by omega)
        (by omega) (by omega) (by rw [hNextCountVal]; exact hNextValMod)

/-- **Full LEB128 `u64` Roundtrip, Length-Bound, and Prefix-Free Framing Theorem**:
    For every 64-bit unsigned integer `value`, whenever Hax-extracted
    `codecs.encode_leb128_u64 value` produces `(encodedBuf, encodedLen)`:
    1. `1 ≤ encodedLen ≤ 10`, and
    2. For ANY buffer `buf` containing `encodedBuf[0..encodedLen]` at offset `start`
       (with arbitrary prefix and arbitrary trailing bytes), Hax-extracted
       `codecs.decode_leb128_u64 buf start` recovers the exact `value` and advances
       the cursor to `start + encodedLen`. -/
theorem encode_decode_leb128_u64_roundtrip
    (value : Std.U64) (encodedBuf : Array Std.U8 10#usize) (encodedLen : Std.Usize)
    (hEnc : encode_leb128_u64 value = ok (encodedBuf, encodedLen)) :
    1 ≤ encodedLen.val ∧ encodedLen.val ≤ 10 ∧
    ∀ (buf : Slice Std.U8) (start : Std.Usize),
      start.val + encodedLen.val ≤ buf.val.length →
      (∀ j, j < encodedLen.val → buf.val[start.val + j]? = encodedBuf.val[j]?) →
      ∃ nextPos : Std.Usize,
        decode_leb128_u64 buf start = ok (some (value, nextPos)) ∧
        nextPos.val = start.val + encodedLen.val := by
  obtain ⟨hLenLo, hLenHi, hCont, hTerm, hTermLt⟩ :=
    encode_leb128_u64_spec value encodedBuf encodedLen hEnc
  refine ⟨hLenLo, hLenHi, ?_⟩
  intro buf start hFits hSliceEq
  unfold decode_leb128_u64
  exact decode_leb128_u64_step_roundtrip value buf start encodedBuf encodedLen
    hLenLo hLenHi hCont hTerm hTermLt hFits hSliceEq
    encodedLen.val start 0#u64 0#u32 0#usize hLenLo (by simp) (by simp) (by simp)
    (by simp [Nat.mod_one])

/-- **Direct Buffer LEB128 `u64` Roundtrip Corollary**: Decoding the array
    produced by `encode_leb128_u64 value` from offset `0` returns
    `ok (some (value, encodedLen))`. -/
theorem encode_decode_leb128_u64_direct
    (value : Std.U64) (encodedBuf : Array Std.U8 10#usize) (encodedLen : Std.Usize)
    (hEnc : encode_leb128_u64 value = ok (encodedBuf, encodedLen)) :
    decode_leb128_u64 (Array.to_slice encodedBuf) 0#usize = ok (some (value, encodedLen)) := by
  obtain ⟨_, hLenHi, hPrefix⟩ := encode_decode_leb128_u64_roundtrip value encodedBuf encodedLen hEnc
  have hBufLen : (Array.to_slice encodedBuf).val.length = 10 := by
    simp [Array.to_slice, array10_len encodedBuf]
  have h0Val : (0#usize : Std.Usize).val = 0 := by decide
  obtain ⟨nextPos, hDec, hNextVal⟩ :=
    hPrefix (Array.to_slice encodedBuf) 0#usize (by omega) (fun j _ => by simp [Array.to_slice])
  have hPosEq : nextPos = encodedLen := UScalar.eq_of_val_eq (by simpa using hNextVal)
  rw [← hPosEq]
  exact hDec

end BuriKernel.Verification.Codecs
