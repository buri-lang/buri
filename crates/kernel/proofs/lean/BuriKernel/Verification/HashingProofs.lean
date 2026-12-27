import BuriKernel.Verification.HashingSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's SHA-256 & Action-Key Hashing Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.hashing.*`), which is called directly by
`crates/hash/src/build/{sha256,action_key}.rs`:

1. `is_ascii_hex_byte_sound`: exact equivalence with `IsAsciiHexByteSpec`.
2. `is_valid_action_key_sound`: `is_valid_action_key` returns `ok true` iff the
   slice has length 64 and every byte is an ASCII hex digit.
3. `sha256_ch_selects_bit`: FIPS 180-4 bit-selection laws for `Ch(x, y, z)`.
4. `sha256_maj_symmetric`: FIPS 180-4 permutation symmetry laws for `Maj(x, y, z)`.
5. `sha256_pad_zero_count_sound`: for any buffered offset `b`, the zero-padding
   count `z` satisfies `z < 64` and `(b + z) % 64 = 56`.
6. `encode_decode_u64_le_roundtrip`: `decode_u64_le (encode_u64_le value) = ok value`
   for every 64-bit unsigned integer `value`.
7. `framed_field_prefix_free_injective`: length-prefixed framing using
   `encode_u64_le` is prefix-free injective — two framed fields with arbitrary
   trailing bytes can collide only if both payloads and both tails are identical.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.hashing
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Hashing

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_u64_inj {leftWord rightWord : Std.U64}
    (hEq : (ok leftWord : RustM Std.U64) = ok rightWord) :
    leftWord = rightWord := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem uscalar_eq_of_bv_eq {ty : UScalarTy} {leftWord rightWord : UScalar ty}
    (hBv : leftWord.bv = rightWord.bv) : leftWord = rightWord := by
  cases leftWord; cases rightWord; simpa using hBv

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

/-- Exact specification of Hax-extracted `hashing.is_ascii_hex_byte`. -/
theorem is_ascii_hex_byte_sound (byte : Std.U8) :
    is_ascii_hex_byte byte = ok true ↔ IsAsciiHexByteSpec byte.val := by
  have h48 : (48#u8 : Std.U8).val = 48 := by decide
  have h57 : (57#u8 : Std.U8).val = 57 := by decide
  have h65 : (65#u8 : Std.U8).val = 65 := by decide
  have h70 : (70#u8 : Std.U8).val = 70 := by decide
  have h97 : (97#u8 : Std.U8).val = 97 := by decide
  have h102 : (102#u8 : Std.U8).val = 102 := by decide
  unfold is_ascii_hex_byte IsAsciiHexByteSpec
  simp only [ge_iff_le, UScalar.le_equiv, h48, h57, h65, h70, h97, h102]
  constructor
  · intro hCond
    have hTrue := ok_bool_inj hCond
    simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] at hTrue
    rcases hTrue with (h1 | h2) | h3
    · exact Or.inl h1
    · exact Or.inr (Or.inl h2)
    · exact Or.inr (Or.inr h3)
  · intro hCond
    apply congrArg ok
    simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
    rcases hCond with h1 | h2 | h3
    · exact Or.inl (Or.inl h1)
    · exact Or.inl (Or.inr h2)
    · exact Or.inr h3

private theorem is_ascii_hex_byte_total (byte : Std.U8) :
    ∃ isHex : Bool, is_ascii_hex_byte byte = ok isHex :=
  ⟨_, rfl⟩

private theorem is_valid_action_key_loop_sound
    (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (accOk : Bool),
      bytes.val.length - idx.val = remaining →
      (is_valid_action_key_loop idx bytes accOk = ok true ↔
        accOk = true ∧
        ∀ pos (hIn : pos < bytes.val.length), idx.val ≤ pos →
          IsAsciiHexByteSpec (bytes.val[pos]'hIn).val) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx accOk hRem
    unfold is_valid_action_key_loop
    rw [loop]
    unfold is_valid_action_key_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      constructor
      · intro hOk
        exact ⟨ok_bool_inj hOk, fun pos hIn hGe => by omega⟩
      · rintro ⟨hAcc, _⟩
        subst hAcc
        rfl
  | succ prevRem ih =>
    intro idx accOk hRem
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := bytes.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    unfold is_valid_action_key_loop
    rw [loop]
    unfold is_valid_action_key_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hInB, hGetB⟩ | ⟨hOutB, _⟩
    · rw [hGetB, bind_ok]
      dsimp only
      set byte := bytes.val[idx.val]'hInB
      obtain ⟨isHex, hHexEq⟩ := is_ascii_hex_byte_total byte
      rw [hHexEq, bind_ok, saturating_add_usize_eq, bind_ok]
      simp only [bind_ok]
      have hTail := ih (UScalar.saturating_add idx 1#usize) (accOk && isHex) (by omega)
      constructor
      · intro hRest
        have ⟨hAnd, hAfter⟩ := hTail.mp hRest
        rw [Bool.and_eq_true] at hAnd
        rcases hAnd with ⟨hAcc, hHexTrue⟩
        rw [hHexTrue] at hHexEq
        have hHere := (is_ascii_hex_byte_sound byte).mp hHexEq
        refine ⟨hAcc, fun pos hPosIn hGe => ?_⟩
        by_cases hEq : pos = idx.val
        · subst hEq; exact hHere
        · exact hAfter pos hPosIn (by omega)
      · rintro ⟨hAcc, hAll⟩
        have hHereTrue := (is_ascii_hex_byte_sound byte).mpr (hAll idx.val hInB (Nat.le_refl _))
        rw [hHexEq] at hHereTrue
        have hHexTrue : isHex = true := ok_bool_inj hHereTrue
        apply hTail.mpr
        refine ⟨by simp [hAcc, hHexTrue], fun pos hPosIn hGe => hAll pos hPosIn (by omega)⟩
    · omega

/-- **Action-Key Validation Theorem**: Hax-extracted `hashing.is_valid_action_key`
    returns `ok true` if and only if `bytes` has length 64 and every byte is an
    ASCII hexadecimal digit. -/
theorem is_valid_action_key_sound (bytes : Slice Std.U8) :
    is_valid_action_key bytes = ok true ↔ IsValidActionKeySpec bytes.val := by
  unfold is_valid_action_key IsValidActionKeySpec
  unfold core.slice.Slice.len rust_primitives.slice.slice_length
  simp only [bind_ok]
  have hLenVal : bytes.len.val = bytes.val.length := by simp [Slice.len]
  have h64 : (64#usize : Std.Usize).val = 64 := by decide
  have hLoop :=
    is_valid_action_key_loop_sound bytes bytes.val.length 0#usize (decide (bytes.len = 64#usize))
      (by simp)
  rw [hLoop]
  constructor
  · rintro ⟨hDec, hAll⟩
    have hLenEq : bytes.len = 64#usize := of_decide_eq_true hDec
    have hEq64 : bytes.val.length = 64 := by
      have := congrArg UScalar.val hLenEq; omega
    exact ⟨hEq64, fun pos hPos => hAll pos hPos (Nat.zero_le _)⟩
  · rintro ⟨hEq64, hAll⟩
    have hLenEq : bytes.len = 64#usize := UScalar.eq_of_val_eq (by omega)
    exact ⟨decide_eq_true hLenEq, fun pos hPos _ => hAll pos hPos⟩

private theorem bv32_ch_laws (maskBits thenBits elseBits : BitVec 32) :
    ((0xffffffff#32 &&& thenBits) ^^^ ((~~~0xffffffff#32) &&& elseBits)) = thenBits ∧
    ((0#32 &&& thenBits) ^^^ ((~~~0#32) &&& elseBits)) = elseBits ∧
    ((maskBits &&& thenBits) ^^^ ((~~~maskBits) &&& thenBits)) = thenBits := by
  bv_decide

/-- **FIPS 180-4 `Ch` Theorem**: Hax-extracted `hashing.sha256_ch` selects `y`
    where `x` has 1-bits, selects `z` where `x` has 0-bits, and is idempotent
    when `y = z`. -/
theorem sha256_ch_selects_bit (maskWord thenWord elseWord : Std.U32) :
    sha256_ch 0xffffffff#u32 thenWord elseWord = ok thenWord ∧
    sha256_ch 0#u32 thenWord elseWord = ok elseWord ∧
    sha256_ch maskWord thenWord thenWord = ok thenWord := by
  unfold sha256_ch
  simp only [lift, bind_ok]
  have ⟨hAllOnes, hAllZeros, hIdem⟩ := bv32_ch_laws maskWord.bv thenWord.bv elseWord.bv
  refine ⟨congrArg ok ?_, congrArg ok ?_, congrArg ok ?_⟩
  · exact uscalar_eq_of_bv_eq hAllOnes
  · exact uscalar_eq_of_bv_eq hAllZeros
  · exact uscalar_eq_of_bv_eq hIdem

private theorem bv32_maj_symm (wordA wordB wordC : BitVec 32) :
    ((wordA &&& wordB) ^^^ (wordA &&& wordC) ^^^ (wordB &&& wordC)) =
      ((wordB &&& wordA) ^^^ (wordB &&& wordC) ^^^ (wordA &&& wordC)) ∧
    ((wordA &&& wordB) ^^^ (wordA &&& wordC) ^^^ (wordB &&& wordC)) =
      ((wordA &&& wordC) ^^^ (wordA &&& wordB) ^^^ (wordC &&& wordB)) ∧
    ((wordA &&& wordA) ^^^ (wordA &&& wordC) ^^^ (wordA &&& wordC)) = wordA := by
  bv_decide

/-- **FIPS 180-4 `Maj` Theorem**: Hax-extracted `hashing.sha256_maj` is
    completely symmetric in its three arguments and returns `a` whenever two
    inputs equal `a`. -/
theorem sha256_maj_symmetric (wordA wordB wordC : Std.U32) :
    sha256_maj wordA wordB wordC = sha256_maj wordB wordA wordC ∧
    sha256_maj wordA wordB wordC = sha256_maj wordA wordC wordB ∧
    sha256_maj wordA wordA wordC = ok wordA := by
  unfold sha256_maj
  simp only [lift, bind_ok]
  have ⟨hSwap12, hSwap23, hTwoAgree⟩ := bv32_maj_symm wordA.bv wordB.bv wordC.bv
  refine ⟨congrArg ok ?_, congrArg ok ?_, congrArg ok ?_⟩
  · exact uscalar_eq_of_bv_eq hSwap12
  · exact uscalar_eq_of_bv_eq hSwap23
  · exact uscalar_eq_of_bv_eq hTwoAgree

private theorem u32_ushr_u32 (word shift : Std.U32) (hHi : shift.val < 32) :
    (word >>> shift) = ok (UScalar.mk (ty := .U32) (word.bv >>> shift.val)) := by
  change UScalar.shiftRight_UScalar word shift = _
  unfold UScalar.shiftRight_UScalar UScalar.shiftRight
  simp only [UScalarTy.numBits, hHi, ↓reduceIte]
  rfl

private theorem u32_shl_u32 (word shift : Std.U32) (hHi : shift.val < 32) :
    (word <<< shift) = ok (UScalar.mk (ty := .U32) (word.bv <<< shift.val)) := by
  change UScalar.shiftLeft_UScalar word shift = _
  unfold UScalar.shiftLeft_UScalar UScalar.shiftLeft
  simp only [UScalarTy.numBits, hHi, ↓reduceIte]
  rfl

private theorem u32_ushr_i32 (word : Std.U32) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 32) :
    (word >>> shift) = ok (UScalar.mk (ty := .U32) (word.bv >>> shift.val.toNat)) := by
  unfold HShiftRight.hShiftRight instHShiftRightUScalarIScalarRustM UScalar.shiftRight_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftRight, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 32 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem u32_rem_32 (n : Std.U32) (hLt : n.val < 32) :
    (n % 32#u32) = ok n := by
  change UScalar.rem n 32#u32 = ok n
  unfold UScalar.rem
  have h32Val : (32#u32 : Std.U32).val = 32 := by decide
  split
  · apply congrArg ok
    apply UScalar.eq_of_val_eq
    change (n.bv % 32#32).toNat = n.val
    rw [BitVec.toNat_umod]
    change n.val % 32 = n.val
    exact Nat.mod_eq_of_lt hLt
  · rename_i hF
    exact absurd (by decide) hF

private theorem u32_sub_from_32 (n : Std.U32) (hLt : n.val < 32) :
    (32#u32 - n) = ok (UScalar.mk (ty := .U32) (BitVec.ofNat 32 (32 - n.val))) := by
  change UScalar.sub 32#u32 n = _
  unfold UScalar.sub
  have h32Val : (32#u32 : Std.U32).val = 32 := by decide
  split
  · omega
  · apply congrArg ok
    apply UScalar.eq_of_val_eq
    rw [h32Val]
    rfl

private theorem u32_rotate_right_const (x n : Std.U32)
    (hPos : 0 < n.val) (hLt : n.val < 32) :
    core.num.U32.rotate_right x n =
      ok (UScalar.mk (ty := .U32) ((x.bv >>> n.val) ^^^ (x.bv <<< (32 - n.val)))) := by
  unfold core.num.U32.rotate_right
  rw [u32_rem_32 n hLt, bind_ok]
  have hNe0 : n ≠ 0#u32 := by
    intro hEq
    have hVal := congrArg UScalar.val hEq
    have h0 : (0#u32 : Std.U32).val = 0 := by decide
    omega
  simp only [hNe0, ↓reduceIte]
  rw [u32_ushr_u32 x n hLt, bind_ok, u32_sub_from_32 n hLt, bind_ok]
  have hCompVal : (UScalar.mk (ty := .U32) (BitVec.ofNat 32 (32 - n.val))).val = 32 - n.val := by
    change (BitVec.ofNat 32 (32 - n.val)).toNat = 32 - n.val
    rw [BitVec.toNat_ofNat]
    exact Nat.mod_eq_of_lt (by omega)
  rw [u32_shl_u32 x _ (by omega), bind_ok, hCompVal]
  rfl

private theorem bv32_big_sigma0_eq (x : BitVec 32) :
    (((x >>> 2) ^^^ (x <<< 30)) ^^^ ((x >>> 13) ^^^ (x <<< 19)) ^^^
      ((x >>> 22) ^^^ (x <<< 10))) =
      (x.rotateRight 2 ^^^ x.rotateRight 13 ^^^ x.rotateRight 22) := by
  bv_decide

private theorem bv32_big_sigma1_eq (x : BitVec 32) :
    (((x >>> 6) ^^^ (x <<< 26)) ^^^ ((x >>> 11) ^^^ (x <<< 21)) ^^^
      ((x >>> 25) ^^^ (x <<< 7))) =
      (x.rotateRight 6 ^^^ x.rotateRight 11 ^^^ x.rotateRight 25) := by
  bv_decide

private theorem bv32_small_sigma0_eq (x : BitVec 32) :
    (((x >>> 7) ^^^ (x <<< 25)) ^^^ ((x >>> 18) ^^^ (x <<< 14)) ^^^ (x >>> 3)) =
      (x.rotateRight 7 ^^^ x.rotateRight 18 ^^^ (x >>> 3)) := by
  bv_decide

private theorem bv32_small_sigma1_eq (x : BitVec 32) :
    (((x >>> 17) ^^^ (x <<< 15)) ^^^ ((x >>> 19) ^^^ (x <<< 13)) ^^^ (x >>> 10)) =
      (x.rotateRight 17 ^^^ x.rotateRight 19 ^^^ (x >>> 10)) := by
  bv_decide

private theorem bv32_sigma_linear (x y : BitVec 32) :
    ((x ^^^ y).rotateRight 2 ^^^ (x ^^^ y).rotateRight 13 ^^^ (x ^^^ y).rotateRight 22) =
      ((x.rotateRight 2 ^^^ x.rotateRight 13 ^^^ x.rotateRight 22) ^^^
       (y.rotateRight 2 ^^^ y.rotateRight 13 ^^^ y.rotateRight 22)) ∧
    ((x ^^^ y).rotateRight 6 ^^^ (x ^^^ y).rotateRight 11 ^^^ (x ^^^ y).rotateRight 25) =
      ((x.rotateRight 6 ^^^ x.rotateRight 11 ^^^ x.rotateRight 25) ^^^
       (y.rotateRight 6 ^^^ y.rotateRight 11 ^^^ y.rotateRight 25)) ∧
    ((x ^^^ y).rotateRight 7 ^^^ (x ^^^ y).rotateRight 18 ^^^ ((x ^^^ y) >>> 3)) =
      ((x.rotateRight 7 ^^^ x.rotateRight 18 ^^^ (x >>> 3)) ^^^
       (y.rotateRight 7 ^^^ y.rotateRight 18 ^^^ (y >>> 3))) ∧
    ((x ^^^ y).rotateRight 17 ^^^ (x ^^^ y).rotateRight 19 ^^^ ((x ^^^ y) >>> 10)) =
      ((x.rotateRight 17 ^^^ x.rotateRight 19 ^^^ (x >>> 10)) ^^^
       (y.rotateRight 17 ^^^ y.rotateRight 19 ^^^ (y >>> 10))) := by
  bv_decide

/-- **FIPS 180-4 `Σ₀` Theorem**: Hax-extracted `hashing.sha256_big_sigma0`
    computes the exact FIPS 180-4 bitvector identity
    `ROTR^2(x) ⊕ ROTR^13(x) ⊕ ROTR^22(x)` for every 32-bit word `x`. -/
theorem sha256_big_sigma0_sound (x : Std.U32) :
    sha256_big_sigma0 x =
      ok (UScalar.mk (ty := .U32)
        (x.bv.rotateRight 2 ^^^ x.bv.rotateRight 13 ^^^ x.bv.rotateRight 22)) := by
  unfold sha256_big_sigma0
  have h2 : (2#u32 : Std.U32).val = 2 := by decide
  have h13 : (13#u32 : Std.U32).val = 13 := by decide
  have h22 : (22#u32 : Std.U32).val = 22 := by decide
  rw [u32_rotate_right_const x 2#u32 (by omega) (by omega), bind_ok,
      u32_rotate_right_const x 13#u32 (by omega) (by omega), bind_ok,
      lift, bind_ok,
      u32_rotate_right_const x 22#u32 (by omega) (by omega), bind_ok]
  simp only [h2, h13, h22]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  exact bv32_big_sigma0_eq x.bv

/-- **FIPS 180-4 `Σ₁` Theorem**: Hax-extracted `hashing.sha256_big_sigma1`
    computes the exact FIPS 180-4 bitvector identity
    `ROTR^6(x) ⊕ ROTR^11(x) ⊕ ROTR^25(x)` for every 32-bit word `x`. -/
theorem sha256_big_sigma1_sound (x : Std.U32) :
    sha256_big_sigma1 x =
      ok (UScalar.mk (ty := .U32)
        (x.bv.rotateRight 6 ^^^ x.bv.rotateRight 11 ^^^ x.bv.rotateRight 25)) := by
  unfold sha256_big_sigma1
  have h6 : (6#u32 : Std.U32).val = 6 := by decide
  have h11 : (11#u32 : Std.U32).val = 11 := by decide
  have h25 : (25#u32 : Std.U32).val = 25 := by decide
  rw [u32_rotate_right_const x 6#u32 (by omega) (by omega), bind_ok,
      u32_rotate_right_const x 11#u32 (by omega) (by omega), bind_ok,
      lift, bind_ok,
      u32_rotate_right_const x 25#u32 (by omega) (by omega), bind_ok]
  simp only [h6, h11, h25]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  exact bv32_big_sigma1_eq x.bv

/-- **FIPS 180-4 `σ₀` Theorem**: Hax-extracted `hashing.sha256_small_sigma0`
    computes the exact FIPS 180-4 bitvector identity
    `ROTR^7(x) ⊕ ROTR^18(x) ⊕ SHR^3(x)` for every 32-bit word `x`. -/
theorem sha256_small_sigma0_sound (x : Std.U32) :
    sha256_small_sigma0 x =
      ok (UScalar.mk (ty := .U32)
        (x.bv.rotateRight 7 ^^^ x.bv.rotateRight 18 ^^^ (x.bv >>> 3))) := by
  unfold sha256_small_sigma0
  have h7 : (7#u32 : Std.U32).val = 7 := by decide
  have h18 : (18#u32 : Std.U32).val = 18 := by decide
  have h3 : (3#i32 : Std.I32).val = 3 := by decide
  rw [u32_rotate_right_const x 7#u32 (by omega) (by omega), bind_ok,
      u32_rotate_right_const x 18#u32 (by omega) (by omega), bind_ok,
      lift, bind_ok,
      u32_ushr_i32 x 3#i32 (by omega) (by omega), bind_ok]
  simp only [h7, h18, h3]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  exact bv32_small_sigma0_eq x.bv

/-- **FIPS 180-4 `σ₁` Theorem**: Hax-extracted `hashing.sha256_small_sigma1`
    computes the exact FIPS 180-4 bitvector identity
    `ROTR^17(x) ⊕ ROTR^19(x) ⊕ SHR^10(x)` for every 32-bit word `x`. -/
theorem sha256_small_sigma1_sound (x : Std.U32) :
    sha256_small_sigma1 x =
      ok (UScalar.mk (ty := .U32)
        (x.bv.rotateRight 17 ^^^ x.bv.rotateRight 19 ^^^ (x.bv >>> 10))) := by
  unfold sha256_small_sigma1
  have h17 : (17#u32 : Std.U32).val = 17 := by decide
  have h19 : (19#u32 : Std.U32).val = 19 := by decide
  have h10 : (10#i32 : Std.I32).val = 10 := by decide
  rw [u32_rotate_right_const x 17#u32 (by omega) (by omega), bind_ok,
      u32_rotate_right_const x 19#u32 (by omega) (by omega), bind_ok,
      lift, bind_ok,
      u32_ushr_i32 x 10#i32 (by omega) (by omega), bind_ok]
  simp only [h17, h19, h10]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  exact bv32_small_sigma1_eq x.bv

/-- **FIPS 180-4 Sigma Linearity Theorem**: All four SHA-256 sigma diffusion
    functions are GF(2)-linear (`σ(x ⊕ y) = σ(x) ⊕ σ(y)`). -/
theorem sha256_sigmas_xor_linear (x y : Std.U32) :
    (do let a ← sha256_big_sigma0 x; let b ← sha256_big_sigma0 y; ok (a ^^^ b)) =
      sha256_big_sigma0 (x ^^^ y) ∧
    (do let a ← sha256_big_sigma1 x; let b ← sha256_big_sigma1 y; ok (a ^^^ b)) =
      sha256_big_sigma1 (x ^^^ y) ∧
    (do let a ← sha256_small_sigma0 x; let b ← sha256_small_sigma0 y; ok (a ^^^ b)) =
      sha256_small_sigma0 (x ^^^ y) ∧
    (do let a ← sha256_small_sigma1 x; let b ← sha256_small_sigma1 y; ok (a ^^^ b)) =
      sha256_small_sigma1 (x ^^^ y) := by
  have ⟨hB0, hB1, hS0, hS1⟩ := bv32_sigma_linear x.bv y.bv
  refine ⟨?_, ?_, ?_, ?_⟩
  · simp only [sha256_big_sigma0_sound, bind_ok]
    exact congrArg ok (uscalar_eq_of_bv_eq hB0.symm)
  · simp only [sha256_big_sigma1_sound, bind_ok]
    exact congrArg ok (uscalar_eq_of_bv_eq hB1.symm)
  · simp only [sha256_small_sigma0_sound, bind_ok]
    exact congrArg ok (uscalar_eq_of_bv_eq hS0.symm)
  · simp only [sha256_small_sigma1_sound, bind_ok]
    exact congrArg ok (uscalar_eq_of_bv_eq hS1.symm)

private theorem usize_and_63_val (word : Std.Usize) :
    (word &&& 63#usize).val = word.val % 64 := by
  have h63 : (63#usize : Std.Usize).val = 2 ^ 6 - 1 := by
    rcases System.Platform.numBits_eq with hBits | hBits <;> simp [UScalar.val, hBits]
  have hAnd : (word &&& 63#usize).val = word.val &&& (63#usize : Std.Usize).val :=
    BitVec.toNat_and word.bv (63#usize : Std.Usize).bv
  rw [hAnd, h63, Nat.and_two_pow_sub_one_eq_mod]

/-- **SHA-256 Padding Alignment Theorem**: For every buffered byte count
    `bufferedAfter0x80`, Hax-extracted `hashing.sha256_pad_zero_count` returns
    a zero-byte count `zeroCount < 64` that lands exactly at offset `56 mod 64`
    for the 8-byte big-endian bit length. -/
theorem sha256_pad_zero_count_sound
    (bufferedAfter0x80 : Std.Usize) :
    ∃ zeroCount : Std.Usize,
      sha256_pad_zero_count bufferedAfter0x80 = ok zeroCount ∧
      zeroCount.val < 64 ∧
      (bufferedAfter0x80.val + zeroCount.val) % 64 = 56 := by
  unfold sha256_pad_zero_count core.num.Usize.wrapping_sub
  unfold rust_primitives.arithmetic.wrapping_sub_usize
  simp only [lift, bind_ok]
  set rem := bufferedAfter0x80 &&& 63#usize
  set diff := Aeneas.Std.Usize.wrapping_sub 120#usize rem
  set zeroCount := diff &&& 63#usize
  have hZVal : zeroCount.val = diff.val % 64 := usize_and_63_val diff
  have hRemVal : rem.val = bufferedAfter0x80.val % 64 := usize_and_63_val bufferedAfter0x80
  refine ⟨zeroCount, rfl, by omega, ?_⟩
  have h120 : (120#usize : Std.Usize).val = 120 := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalar.val, hBits]
  have hDiffVal : diff.val = 120 - rem.val := by
    have hLe : rem.bv ≤ (120#usize : Std.Usize).bv := by
      rw [BitVec.le_def]
      change rem.val ≤ (120#usize : Std.Usize).val
      omega
    have hSub : ((120#usize : Std.Usize).bv - rem.bv).toNat =
        (120#usize : Std.Usize).bv.toNat - rem.bv.toNat :=
      BitVec.toNat_sub_of_le hLe
    have hDiffEq : diff.val = ((120#usize : Std.Usize).bv - rem.bv).toNat := rfl
    have h120Bv : (120#usize : Std.Usize).bv.toNat = 120 := h120
    have hRemBv : rem.bv.toNat = rem.val := rfl
    omega
  omega

private theorem bv64_le_roundtrip (word : BitVec 64) :
    let b0 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 (word &&& 255#64))
    let b1 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 8) &&& 255#64))
    let b2 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 16) &&& 255#64))
    let b3 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 24) &&& 255#64))
    let b4 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 32) &&& 255#64))
    let b5 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 40) &&& 255#64))
    let b6 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 48) &&& 255#64))
    let b7 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 56) &&& 255#64))
    (((((((b0 ||| (b1 <<< 8)) ||| (b2 <<< 16)) ||| (b3 <<< 24)) |||
      (b4 <<< 32)) ||| (b5 <<< 40)) ||| (b6 <<< 48)) ||| (b7 <<< 56)) = word := by
  bv_decide

private theorem u64_ushr_i32 (word : Std.U64) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 64) :
    (word >>> shift) = ok (UScalar.mk (ty := .U64) (word.bv >>> shift.val.toNat)) := by
  unfold HShiftRight.hShiftRight instHShiftRightUScalarIScalarRustM UScalar.shiftRight_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftRight, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 64 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem u64_shl_i32 (word : Std.U64) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 64) :
    (word <<< shift) = ok (UScalar.mk (ty := .U64) (word.bv <<< shift.val.toNat)) := by
  unfold HShiftLeft.hShiftLeft instHShiftLeftUScalarIScalarRustM UScalar.shiftLeft_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftLeft, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 64 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem array8_index_usize
    (b0 b1 b2 b3 b4 b5 b6 b7 : Std.U8) (idx : Std.Usize)
    (hIn : idx.val < 8) :
    Array.index_usize (Array.make 8#usize [b0, b1, b2, b3, b4, b5, b6, b7]) idx =
      ok ([b0, b1, b2, b3, b4, b5, b6, b7][idx.val]'(by simpa using hIn)) := by
  unfold Array.index_usize Array.make
  have hLen : [b0, b1, b2, b3, b4, b5, b6, b7].length = (8#usize : Std.Usize).val := by simp
  have hVal : (Array.from (n := 8#usize) [b0, b1, b2, b3, b4, b5, b6, b7] hLen).val =
      [b0, b1, b2, b3, b4, b5, b6, b7] := Array.from_val _ _
  have hGet : (Array.from (n := 8#usize) [b0, b1, b2, b3, b4, b5, b6, b7] hLen)[idx]? =
      some ([b0, b1, b2, b3, b4, b5, b6, b7][idx.val]'(by simpa using hIn)) := by
    change (Array.from (n := 8#usize) [b0, b1, b2, b3, b4, b5, b6, b7] hLen).val[idx.val]? = _
    rw [hVal]
    exact List.getElem?_eq_getElem (by simpa using hIn)
  rw [hGet]

/-- **Little-Endian 64-Bit Codec Roundtrip Theorem**: Hax-extracted
    `hashing.decode_u64_le` is the exact left inverse of `hashing.encode_u64_le`
    for every 64-bit unsigned integer `value`. -/
theorem encode_decode_u64_le_roundtrip (value : Std.U64) :
    (do
      let encoded ← encode_u64_le value
      decode_u64_le encoded) = ok value := by
  have h8 : (8#i32 : Std.I32).val = 8 := by decide
  have h16 : (16#i32 : Std.I32).val = 16 := by decide
  have h24 : (24#i32 : Std.I32).val = 24 := by decide
  have h32 : (32#i32 : Std.I32).val = 32 := by decide
  have h40 : (40#i32 : Std.I32).val = 40 := by decide
  have h48 : (48#i32 : Std.I32).val = 48 := by decide
  have h56 : (56#i32 : Std.I32).val = 56 := by decide
  unfold encode_u64_le decode_u64_le
  simp only [lift, bind_ok,
    u64_ushr_i32 value 8#i32 (by omega) (by omega),
    u64_ushr_i32 value 16#i32 (by omega) (by omega),
    u64_ushr_i32 value 24#i32 (by omega) (by omega),
    u64_ushr_i32 value 32#i32 (by omega) (by omega),
    u64_ushr_i32 value 40#i32 (by omega) (by omega),
    u64_ushr_i32 value 48#i32 (by omega) (by omega),
    u64_ushr_i32 value 56#i32 (by omega) (by omega)]
  simp only [
    array8_index_usize _ _ _ _ _ _ _ _ 0#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 1#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 2#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 3#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 4#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 5#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 6#usize (by decide),
    array8_index_usize _ _ _ _ _ _ _ _ 7#usize (by decide),
    bind_ok,
    u64_shl_i32 _ 8#i32 (by omega) (by omega),
    u64_shl_i32 _ 16#i32 (by omega) (by omega),
    u64_shl_i32 _ 24#i32 (by omega) (by omega),
    u64_shl_i32 _ 32#i32 (by omega) (by omega),
    u64_shl_i32 _ 40#i32 (by omega) (by omega),
    u64_shl_i32 _ 48#i32 (by omega) (by omega),
    u64_shl_i32 _ 56#i32 (by omega) (by omega),
    h8, h16, h24, h32, h40, h48, h56]
  apply congrArg ok
  apply uscalar_eq_of_bv_eq
  exact bv64_le_roundtrip value.bv

/-- **Length-Prefixed Framing Injectivity Theorem**: Prefixing each hashed
    field with `encode_u64_le payload.length` (as `Sha256::field` does) is
    prefix-free injective: if two framed streams agree, then both payloads and
    both trailing byte suffixes must be identical. -/
theorem framed_field_prefix_free_injective
    (lenA lenB : Std.U64)
    (encodedA encodedB : Array Std.U8 8#usize)
    (payloadA payloadB tailA tailB : List Std.U8)
    (hLenA : payloadA.length = lenA.val)
    (hLenB : payloadB.length = lenB.val)
    (hEncA : encode_u64_le lenA = ok encodedA)
    (hEncB : encode_u64_le lenB = ok encodedB)
    (hStreamEq :
      frameFieldBytes encodedA.val payloadA ++ tailA =
      frameFieldBytes encodedB.val payloadB ++ tailB) :
    payloadA = payloadB ∧ tailA = tailB := by
  unfold frameFieldBytes at hStreamEq
  rw [List.append_assoc, List.append_assoc] at hStreamEq
  have hPrefixLenEq : encodedA.val.length = encodedB.val.length := by
    rw [encodedA.property, encodedB.property]
  have ⟨hPrefixEq, hRestEq⟩ := List.append_inj hStreamEq hPrefixLenEq
  have hArrEq : encodedA = encodedB := by
    rcases encodedA with ⟨la⟩
    rcases encodedB with ⟨lb⟩
    have hToList : la.toList = lb.toList := hPrefixEq
    have hHeq : la ≍ lb := by
      have hA := @Data.ListN.ListN.to_from_inverse Std.U8 (8#usize).val la
      have hB := @Data.ListN.ListN.to_from_inverse Std.U8 (8#usize).val lb
      rw [hToList] at hA
      exact hA.symm.trans hB
    have hListEq : la = lb := eq_of_heq hHeq
    subst hListEq
    rfl
  have hDecA : decode_u64_le encodedA = ok lenA := by
    have hRt := encode_decode_u64_le_roundtrip lenA
    rw [hEncA, bind_ok] at hRt
    exact hRt
  have hDecB : decode_u64_le encodedB = ok lenB := by
    have hRt := encode_decode_u64_le_roundtrip lenB
    rw [hEncB, bind_ok] at hRt
    exact hRt
  rw [hArrEq, hDecB] at hDecA
  have hLenValEq : lenA = lenB := (ok_u64_inj hDecA).symm
  have hPayloadLenEq : payloadA.length = payloadB.length := by
    rw [hLenA, hLenB, hLenValEq]
  exact List.append_inj hRestEq hPayloadLenEq

end BuriKernel.Verification.Hashing
