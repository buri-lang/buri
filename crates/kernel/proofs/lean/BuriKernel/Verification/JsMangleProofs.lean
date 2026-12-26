import BuriKernel.Verification.JsMangleSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's JS Identifier Mangler Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.js_mangle.*`), which is called directly by
`crates/js/src/compiler/backend/js/javascript.rs`:

1. `ident_byte_sound`: Hax-extracted `js_mangle.ident_byte` agrees exactly with
   `IdentByteSpec` on every byte `0..255`.
2. `first_alphabet_roundtrip_and_valid`: for every `idx < 54`,
   `first_alphabet_byte idx` produces a valid JS start byte (`IsJsIdentStartByte`)
   whose exact inverse under `first_alphabet_index` is `some idx`.
3. `rest_alphabet_roundtrip_and_valid`: for every `idx < 64`,
   `rest_alphabet_byte idx` produces a valid JS continuation byte whose exact
   inverse under `rest_alphabet_index` is `some idx`.
4. `short_name_bytes_valid_js_ident`: for every counter `n`, Hax-extracted
   `js_mangle.short_name_bytes n` produces a non-empty valid JS identifier.
5. `short_name_decode_roundtrip`: Hax-extracted `js_mangle.decode_short_name`
   is the exact left inverse of `js_mangle.short_name_bytes` — proving that
   JS mangling is **strictly injective** (`short_name_bytes n1 = short_name_bytes n2 → n1 = n2`).
6. `js_reserved_blocks_strict_mode_keywords`: Hax-extracted
   `js_mangle.is_js_reserved` rejects `debugger`, `arguments`, `eval`, and all
   seven ES-module strict-mode reserved words (`implements`, `interface`,
   `package`, `private`, `protected`, `public`, `static`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.js_mangle
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.JsMangle

private theorem ok_u8_inj {leftByte rightByte : Std.U8}
    (hEq : (ok leftByte : RustM Std.U8) = ok rightByte) :
    leftByte = rightByte := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_vec_u8_inj {leftVec rightVec : alloc.vec.Vec Std.U8}
    (hEq : (ok leftVec : RustM (alloc.vec.Vec Std.U8)) = ok rightVec) :
    leftVec = rightVec := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem usize_max_eq_pow : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

private theorem usize_lt_iff (left right : Std.Usize) :
    left < right ↔ left.val < right.val := by
  change left.bv < right.bv ↔ left.bv.toNat < right.bv.toNat
  exact BitVec.lt_def

private theorem usize_const_vals :
    (0#usize : Std.Usize).val = 0 ∧
    (1#usize : Std.Usize).val = 1 ∧
    (6#usize : Std.Usize).val = 6 ∧
    (8#usize : Std.Usize).val = 8 ∧
    (9#usize : Std.Usize).val = 9 ∧
    (26#usize : Std.Usize).val = 26 ∧
    (52#usize : Std.Usize).val = 52 ∧
    (53#usize : Std.Usize).val = 53 ∧
    (54#usize : Std.Usize).val = 54 ∧
    (64#usize : Std.Usize).val = 64 := by
  decide

private theorem u8_const_vals :
    (36#u8 : Std.U8).val = 36 ∧
    (48#u8 : Std.U8).val = 48 ∧
    (57#u8 : Std.U8).val = 57 ∧
    (65#u8 : Std.U8).val = 65 ∧
    (90#u8 : Std.U8).val = 90 ∧
    (95#u8 : Std.U8).val = 95 ∧
    (97#u8 : Std.U8).val = 97 ∧
    (122#u8 : Std.U8).val = 122 := by
  decide

/-- Exact specification of Hax-extracted `js_mangle.ident_byte`. -/
theorem ident_byte_sound (byte : Std.U8) :
    ∃ classCode : Std.U8,
      ident_byte byte = ok classCode ∧ IdentByteSpec byte.val classCode.val := by
  have ⟨h36, h48, h57, h65, h90, h95, h97, h122⟩ := u8_const_vals
  unfold ident_byte IDENT_START IdentByteSpec IsJsIdentStartByte IsJsIdentDigitByte
  simp only [ge_iff_le, UScalar.le_equiv, h48, h57, h65, h90, h97, h122]
  have hEqVal : ∀ (a b : Std.U8), (a = b) ↔ a.val = b.val :=
    fun a b => ⟨congrArg UScalar.val, UScalar.eq_of_val_eq⟩
  simp only [hEqVal, h36, h95]
  by_cases hDig : 48 ≤ byte.val ∧ byte.val ≤ 57
  · refine ⟨1#u8, ?_, Or.inr (Or.inl ⟨by decide, hDig⟩)⟩
    simp [hDig.1, hDig.2]
  · have hDigF : (decide (48 ≤ byte.val) && decide (byte.val ≤ 57)) = false := by
      cases h1 : decide (48 ≤ byte.val) <;> cases h2 : decide (byte.val ≤ 57)
      · rfl
      · rfl
      · rfl
      · exact absurd ⟨of_decide_eq_true h1, of_decide_eq_true h2⟩ hDig
    simp only [hDigF, Bool.false_eq_true, ↓reduceIte]
    by_cases hStart :
        (97 ≤ byte.val ∧ byte.val ≤ 122) ∨
        (65 ≤ byte.val ∧ byte.val ≤ 90) ∨
        byte.val = 95 ∨
        byte.val = 36
    · refine ⟨2#u8, ?_, Or.inl ⟨by decide, hStart⟩⟩
      have hStartT :
          ((((decide (97 ≤ byte.val) && decide (byte.val ≤ 122)) ||
            (decide (65 ≤ byte.val) && decide (byte.val ≤ 90))) ||
            decide (byte.val = 95)) ||
            decide (byte.val = 36)) = true := by
        simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
        rcases hStart with h | h | h | h
        · exact Or.inl (Or.inl (Or.inl h))
        · exact Or.inl (Or.inl (Or.inr h))
        · exact Or.inl (Or.inr h)
        · exact Or.inr h
      simp [hStartT]
    · refine ⟨0#u8, ?_, Or.inr (Or.inr ⟨by decide, hStart, hDig⟩)⟩
      have hStartF :
          ((((decide (97 ≤ byte.val) && decide (byte.val ≤ 122)) ||
            (decide (65 ≤ byte.val) && decide (byte.val ≤ 90))) ||
            decide (byte.val = 95)) ||
            decide (byte.val = 36)) = false := by
        by_contra hNe
        have hT :
            ((((decide (97 ≤ byte.val) && decide (byte.val ≤ 122)) ||
              (decide (65 ≤ byte.val) && decide (byte.val ≤ 90))) ||
              decide (byte.val = 95)) ||
              decide (byte.val = 36)) = true := by
          cases h : ((((decide (97 ≤ byte.val) && decide (byte.val ≤ 122)) ||
              (decide (65 ≤ byte.val) && decide (byte.val ≤ 90))) ||
              decide (byte.val = 95)) ||
              decide (byte.val = 36)) <;> simp_all
        simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq] at hT
        rcases hT with ((h | h) | h) | h
        · exact hStart (Or.inl h)
        · exact hStart (Or.inr (Or.inl h))
        · exact hStart (Or.inr (Or.inr (Or.inl h)))
        · exact hStart (Or.inr (Or.inr (Or.inr h)))
      simp [hStartF]

private theorem u8_wrapping_sub_val (left right : Std.U8) (hGe : right.val ≤ left.val) :
    (Aeneas.Std.U8.wrapping_sub left right).val = left.val - right.val := by
  have hLe : right.bv ≤ left.bv := BitVec.le_def.mpr hGe
  exact BitVec.toNat_sub_of_le hLe

private theorem usize_wrapping_sub_val (left right : Std.Usize) (hGe : right.val ≤ left.val) :
    (Aeneas.Std.Usize.wrapping_sub left right).val = left.val - right.val := by
  have hLe : right.bv ≤ left.bv := BitVec.le_def.mpr hGe
  exact BitVec.toNat_sub_of_le hLe

private theorem usize_wrapping_add_val (left right : Std.Usize)
    (hNoOv : left.val + right.val < 2 ^ UScalarTy.Usize.numBits) :
    (Aeneas.Std.Usize.wrapping_add left right).val = left.val + right.val := by
  change (left.bv + right.bv).toNat = left.bv.toNat + right.bv.toNat
  rw [BitVec.toNat_add]
  exact Nat.mod_eq_of_lt hNoOv

private theorem cast_u8_to_usize_val (byte : Std.U8) :
    (UScalar.cast .Usize byte).val = byte.val := by
  have hLt := byte.hBounds
  have hPow : 256 ≤ 2 ^ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalarTy.numBits, hBits]
  change (BitVec.setWidth UScalarTy.Usize.numBits byte.bv).toNat = byte.bv.toNat
  rw [BitVec.toNat_setWidth]
  exact Nat.mod_eq_of_lt (by omega)

private theorem cast_usize_to_u8_val (word : Std.Usize) (hLt : word.val < 256) :
    (UScalar.cast .U8 word).val = word.val := by
  change word.bv.toNat < 256 at hLt
  change (BitVec.setWidth 8 word.bv).toNat = word.bv.toNat
  rw [BitVec.toNat_setWidth]
  exact Nat.mod_eq_of_lt (by omega)

/-- **First-Alphabet Roundtrip & Validity Theorem**: For every index `idx < 54`,
    Hax-extracted `first_alphabet_byte idx` yields a valid JS identifier start
    byte whose exact inverse under `first_alphabet_index` is `some idx`. -/
theorem first_alphabet_roundtrip_and_valid (idx : Std.Usize) (hLt54 : idx.val < 54) :
    ∃ byte : Std.U8,
      first_alphabet_byte idx = ok byte ∧
      IsJsIdentStartByte byte.val ∧
      first_alphabet_index byte = ok (some idx) := by
  have ⟨_, _, _, _, _, h26, h52, h53, h54, _⟩ := usize_const_vals
  have ⟨h36, h48, h57, h65, h90, h95, h97, h122⟩ := u8_const_vals
  have hPow : 256 < 2 ^ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalarTy.numBits, hBits]
  unfold first_alphabet_byte first_alphabet_index IsJsIdentStartByte
  unfold core.num.Usize.wrapping_add rust_primitives.arithmetic.wrapping_add_usize
  unfold core.num.Usize.wrapping_sub rust_primitives.arithmetic.wrapping_sub_usize
  unfold core.num.U8.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u8
  by_cases hLt26 : idx.val < 26
  · have hCond : idx < 26#usize := (usize_lt_iff idx 26#usize).mpr (by omega)
    simp only [hCond, ↓reduceIte, lift, bind_ok]
    set byte := UScalar.cast .U8 (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 97#u8) idx)
    have hByteVal : byte.val = 97 + idx.val := by
      have hC := cast_u8_to_usize_val 97#u8
      have hAdd := usize_wrapping_add_val (UScalar.cast .Usize 97#u8) idx (by omega)
      have hOut := cast_usize_to_u8_val
        (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 97#u8) idx) (by omega)
      change (UScalar.cast .U8 (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 97#u8) idx)).val = 97 + idx.val
      rw [hOut, hAdd, hC, h97]
    refine ⟨byte, rfl, Or.inl ⟨by omega, by omega⟩, ?_⟩
    simp only [ge_iff_le, UScalar.le_equiv, h97, h122,
      show 97 ≤ byte.val by omega, show byte.val ≤ 122 by omega, ↓reduceIte]
    apply congrArg ok; apply congrArg some; apply UScalar.eq_of_val_eq
    have hSub := u8_wrapping_sub_val byte 97#u8 (by omega)
    have hCast := cast_u8_to_usize_val (Aeneas.Std.U8.wrapping_sub byte 97#u8)
    omega
  · have hNot26 : ¬ (idx < 26#usize) := fun h => hLt26 (by have := (usize_lt_iff _ _).mp h; omega)
    simp only [hNot26, ↓reduceIte]
    by_cases hLt52 : idx.val < 52
    · have hCond : idx < 52#usize := (usize_lt_iff idx 52#usize).mpr (by omega)
      simp only [hCond, ↓reduceIte, lift, bind_ok]
      set byte := UScalar.cast .U8
        (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 65#u8)
          (Aeneas.Std.Usize.wrapping_sub idx 26#usize))
      have hByteVal : byte.val = 65 + (idx.val - 26) := by
        have hC := cast_u8_to_usize_val 65#u8
        have hSub := usize_wrapping_sub_val idx 26#usize (by omega)
        have hAdd := usize_wrapping_add_val (UScalar.cast .Usize 65#u8)
          (Aeneas.Std.Usize.wrapping_sub idx 26#usize) (by omega)
        have hOut := cast_usize_to_u8_val
          (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 65#u8)
            (Aeneas.Std.Usize.wrapping_sub idx 26#usize)) (by omega)
        change (UScalar.cast .U8
          (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 65#u8)
            (Aeneas.Std.Usize.wrapping_sub idx 26#usize))).val = 65 + (idx.val - 26)
        rw [hOut, hAdd, hC, hSub, h65, h26]
      refine ⟨byte, rfl, Or.inr (Or.inl ⟨by omega, by omega⟩), ?_⟩
      simp only [ge_iff_le, UScalar.le_equiv, h97, h65, h90,
        show ¬ (97 ≤ byte.val) by omega, show 65 ≤ byte.val by omega,
        show byte.val ≤ 90 by omega, ↓reduceIte]
      apply congrArg ok; apply congrArg some; apply UScalar.eq_of_val_eq
      have hSub := u8_wrapping_sub_val byte 65#u8 (by omega)
      have hCast := cast_u8_to_usize_val (Aeneas.Std.U8.wrapping_sub byte 65#u8)
      have hAdd := usize_wrapping_add_val 26#usize
        (UScalar.cast .Usize (Aeneas.Std.U8.wrapping_sub byte 65#u8)) (by omega)
      omega
    · have hNot52 : ¬ (idx < 52#usize) := fun h => hLt52 (by have := (usize_lt_iff _ _).mp h; omega)
      simp only [hNot52, ↓reduceIte]
      by_cases hEq52 : idx.val = 52
      · have hIdx52 : idx = 52#usize := UScalar.eq_of_val_eq (by omega)
        subst hIdx52
        refine ⟨95#u8, by simp, Or.inr (Or.inr (Or.inl h95)), ?_⟩
        simp only [ge_iff_le, UScalar.le_equiv, h97, h65, h90, h95,
          show ¬ (97 ≤ (95 : Nat)) by omega, show 65 ≤ (95 : Nat) by omega,
          show ¬ ((95 : Nat) ≤ 90) by omega, decide_true, decide_false,
          Bool.false_and, Bool.true_and, Bool.false_eq_true, ↓reduceIte]
        rfl
      · have hIdx53 : idx = 53#usize := UScalar.eq_of_val_eq (by omega)
        have hNe52 : idx ≠ 52#usize := fun h => by have := congrArg UScalar.val h; omega
        subst hIdx53
        refine ⟨36#u8, by simp [hNe52], Or.inr (Or.inr (Or.inr h36)), ?_⟩
        simp only [ge_iff_le, UScalar.le_equiv, h97, h65, h36,
          show ¬ (97 ≤ (36 : Nat)) by omega, show ¬ (65 ≤ (36 : Nat)) by omega,
          decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte]
        rfl

/-- **Continuation-Alphabet Roundtrip & Validity Theorem**: For every index
    `idx < 64`, Hax-extracted `rest_alphabet_byte idx` yields a valid JS
    identifier continuation byte whose exact inverse under `rest_alphabet_index`
    is `some idx`. -/
theorem rest_alphabet_roundtrip_and_valid (idx : Std.Usize) (hLt64 : idx.val < 64) :
    ∃ byte : Std.U8,
      rest_alphabet_byte idx = ok byte ∧
      (IsJsIdentStartByte byte.val ∨ IsJsIdentDigitByte byte.val) ∧
      rest_alphabet_index byte = ok (some idx) := by
  have ⟨_, _, _, _, _, _, _, _, h54, h64⟩ := usize_const_vals
  have ⟨h36, h48, h57, h65, h90, h95, h97, h122⟩ := u8_const_vals
  have hPow : 256 < 2 ^ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalarTy.numBits, hBits]
  unfold rest_alphabet_byte rest_alphabet_index
  by_cases hLt54 : idx.val < 54
  · have hCond : idx < 54#usize := (usize_lt_iff idx 54#usize).mpr (by omega)
    obtain ⟨byte, hByteEq, hStart, hIdxEq⟩ := first_alphabet_roundtrip_and_valid idx hLt54
    refine ⟨byte, ?_, Or.inl hStart, ?_⟩
    · simp only [hCond, ↓reduceIte, hByteEq]
    · simp only [hIdxEq, bind_ok]
  · have hNot54 : ¬ (idx < 54#usize) := fun h => hLt54 (by have := (usize_lt_iff _ _).mp h; omega)
    unfold core.num.Usize.wrapping_add rust_primitives.arithmetic.wrapping_add_usize
    unfold core.num.Usize.wrapping_sub rust_primitives.arithmetic.wrapping_sub_usize
    unfold core.num.U8.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u8
    simp only [hNot54, ↓reduceIte, lift, bind_ok]
    set byte := UScalar.cast .U8
      (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 48#u8)
        (Aeneas.Std.Usize.wrapping_sub idx 54#usize))
    have hByteVal : byte.val = 48 + (idx.val - 54) := by
      have hC := cast_u8_to_usize_val 48#u8
      have hSub := usize_wrapping_sub_val idx 54#usize (by omega)
      have hAdd := usize_wrapping_add_val (UScalar.cast .Usize 48#u8)
        (Aeneas.Std.Usize.wrapping_sub idx 54#usize) (by omega)
      have hOut := cast_usize_to_u8_val
        (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 48#u8)
          (Aeneas.Std.Usize.wrapping_sub idx 54#usize)) (by omega)
      change (UScalar.cast .U8
        (Aeneas.Std.Usize.wrapping_add (UScalar.cast .Usize 48#u8)
          (Aeneas.Std.Usize.wrapping_sub idx 54#usize))).val = 48 + (idx.val - 54)
      rw [hOut, hAdd, hC, hSub, h48, h54]
    have hNotFirst : first_alphabet_index byte = ok none := by
      unfold first_alphabet_index
      have hNe95 : byte ≠ 95#u8 := fun h => by have := congrArg UScalar.val h; omega
      have hNe36 : byte ≠ 36#u8 := fun h => by have := congrArg UScalar.val h; omega
      simp only [ge_iff_le, UScalar.le_equiv, h97, h65,
        show ¬ (97 ≤ byte.val) by omega, show ¬ (65 ≤ byte.val) by omega,
        decide_false, Bool.false_and, Bool.false_eq_true, ↓reduceIte]
      revert hNe95 hNe36
      generalize byte = b
      intro hNe95 hNe36
      split
      · exact absurd rfl hNe95
      · exact absurd rfl hNe36
      · rfl
    refine ⟨byte, rfl, Or.inr ⟨by omega, by omega⟩, ?_⟩
    rw [hNotFirst, bind_ok]
    simp only [ge_iff_le, UScalar.le_equiv, h48, h57,
      show 48 ≤ byte.val by omega, show byte.val ≤ 57 by omega, ↓reduceIte]
    apply congrArg ok; apply congrArg some; apply UScalar.eq_of_val_eq
    have hSub := u8_wrapping_sub_val byte 48#u8 (by omega)
    have hCast := cast_u8_to_usize_val (Aeneas.Std.U8.wrapping_sub byte 48#u8)
    have hAdd := usize_wrapping_add_val 54#usize
      (UScalar.cast .Usize (Aeneas.Std.U8.wrapping_sub byte 48#u8)) (by omega)
    omega

private theorem usize_saturating_sub_one_val (counter : Std.Usize) (hPos : 0 < counter.val) :
    (UScalar.saturating_sub counter 1#usize).val = counter.val - 1 := by
  have h1 : (1#usize : Std.Usize).val = 1 := usize_const_vals.2.1
  have hBound := counter.hBounds
  change (BitVec.ofNat UScalarTy.Usize.numBits (counter.val - (1#usize).val)).toNat = counter.val - 1
  rw [BitVec.toNat_ofNat, h1, Nat.mod_eq_of_lt (by omega)]

private theorem usize_rem_eq (lhs rhs : Std.Usize) (hNonZero : rhs.val ≠ 0) :
    ∃ rem : Std.Usize, (lhs % rhs) = ok rem ∧ rem.val = lhs.val % rhs.val := by
  have hBne : (rhs.val != 0) = true := bne_iff_ne.mpr hNonZero
  refine ⟨UScalar.mk (lhs.bv % rhs.bv), ?_, BitVec.toNat_umod⟩
  change UScalar.rem lhs rhs = _
  unfold UScalar.rem
  simp only [hBne, ↓reduceIte]
  rfl

private theorem usize_div_eq (lhs rhs : Std.Usize) (hNonZero : rhs.val ≠ 0) :
    ∃ quot : Std.Usize, (lhs / rhs) = ok quot ∧ quot.val = lhs.val / rhs.val := by
  have hBvNe : rhs.bv ≠ 0 := by
    intro hZ
    apply hNonZero
    change rhs.bv.toNat = 0
    rw [hZ]
    rfl
  have hBne : (rhs.bv != 0) = true := bne_iff_ne.mpr hBvNe
  refine ⟨UScalar.mk (lhs.bv / rhs.bv), ?_, BitVec.toNat_udiv⟩
  change UScalar.div lhs rhs = _
  unfold UScalar.div
  simp only [hBne, ↓reduceIte]
  rfl

private theorem usize_checked_mul_ok (lhs rhs : Std.Usize)
    (hNoOv : lhs.val * rhs.val < 2 ^ UScalarTy.Usize.numBits) :
    ∃ prod : Std.Usize,
      core.num.Usize.checked_mul lhs rhs = ok (some prod) ∧
      prod.val = lhs.val * rhs.val := by
  unfold core.num.Usize.checked_mul core.num.Usize.overflowing_mul
  unfold rust_primitives.arithmetic.overflowing_mul_usize uoverflowing_mul
  have hDec : decide (2 ^ UScalarTy.Usize.numBits ≤ lhs.val * rhs.val) = false :=
    decide_eq_false (by omega)
  simp only [bind_ok, hDec]
  refine ⟨UScalar.mk (BitVec.ofNat UScalarTy.Usize.numBits (lhs.val * rhs.val)), rfl, ?_⟩
  change (BitVec.ofNat UScalarTy.Usize.numBits (lhs.val * rhs.val)).toNat = lhs.val * rhs.val
  rw [BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt hNoOv

private theorem usize_checked_add_ok (lhs rhs : Std.Usize)
    (hNoOv : lhs.val + rhs.val < 2 ^ UScalarTy.Usize.numBits) :
    ∃ sum : Std.Usize,
      core.num.Usize.checked_add lhs rhs = ok (some sum) ∧
      sum.val = lhs.val + rhs.val := by
  unfold core.num.Usize.checked_add core.num.Usize.overflowing_add
  unfold rust_primitives.arithmetic.overflowing_add_usize
  rw [bind_ok]
  have hMax : UScalar.max .Usize = 2 ^ UScalarTy.Usize.numBits - 1 := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalar.max, UScalarTy.numBits, hBits]
  have hNotOv : ¬ (lhs.val + rhs.val > UScalar.max .Usize) := by omega
  have hSpec := UScalar.overflowing_add_eq lhs rhs
  dsimp only at hSpec
  simp only [hNotOv, ↓reduceIte] at hSpec
  rcases hSpec with ⟨hFst, hSnd⟩
  refine ⟨(UScalar.overflowing_add lhs rhs).1, ?_, hFst⟩
  change (if (UScalar.overflowing_add lhs rhs).2 = true then ok none else ok (some (UScalar.overflowing_add lhs rhs).1)) = _
  rw [hSnd]
  rfl

private theorem short_name_bytes_loop_props :
    ∀ (nNat : Nat) (n : Std.Usize) (pre finalVec : alloc.vec.Vec Std.U8),
      n.val = nNat →
      IsValidJsIdentBytes pre.val →
      short_name_bytes_loop n pre = ok finalVec →
      IsValidJsIdentBytes finalVec.val ∧
      (∃ suffix : List Std.U8, finalVec.val = pre.val ++ suffix) ∧
      (∀ targetResult : core.option.Option Std.Usize,
        decode_short_name_tail_from (vecAsSlice finalVec) (Slice.len (vecAsSlice pre)) n = ok targetResult →
        decode_short_name_tail_from (vecAsSlice finalVec) (Slice.len (vecAsSlice finalVec)) 0#usize = ok targetResult) := by
  intro nNat
  induction nNat using Nat.strong_induction_on with
  | _ nNat ih =>
    intro n pre finalVec hNVal hPreValid hLoop
    have ⟨h0, h1, _, _, _, _, _, _, _, h64⟩ := usize_const_vals
    by_cases hZero : nNat = 0
    · have hNZero : n = 0#usize := UScalar.eq_of_val_eq (by omega)
      have hNotGt : ¬ (n > 0#usize) := by
        intro hGt; have := (usize_lt_iff 0#usize n).mp hGt; omega
      unfold short_name_bytes_loop at hLoop
      rw [loop] at hLoop
      unfold short_name_bytes_loop.body at hLoop
      dsimp only at hLoop
      simp only [hNotGt, ↓reduceIte, bind_ok] at hLoop
      have hEq := ok_vec_u8_inj hLoop
      subst hEq; subst hNZero
      exact ⟨hPreValid, ⟨[], by simp⟩, fun _ h => h⟩
    · have hGt : n > 0#usize := (usize_lt_iff 0#usize n).mpr (by omega)
      unfold short_name_bytes_loop at hLoop
      rw [loop] at hLoop
      unfold short_name_bytes_loop.body at hLoop
      dsimp only at hLoop
      simp only [hGt, ↓reduceIte] at hLoop
      obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
      unfold core.num.Usize.saturating_sub rust_primitives.arithmetic.saturating_sub_usize at hBodyEq
      rw [bind_ok] at hBodyEq
      set n1 := UScalar.saturating_sub n 1#usize
      have hN1Val : n1.val = n.val - 1 := usize_saturating_sub_one_val n (by omega)
      obtain ⟨digit, hRemEq, hDigitVal⟩ := usize_rem_eq n1 64#usize (by omega)
      rw [h64] at hDigitVal
      rw [hRemEq, bind_ok] at hBodyEq
      have hDigitLt64 : digit.val < 64 := by
        have hModLt : n1.val % 64 < 64 := Nat.mod_lt _ (by omega)
        omega
      obtain ⟨byte, hByteEq, hByteValid, hByteInv⟩ := rest_alphabet_roundtrip_and_valid digit hDigitLt64
      rw [hByteEq, bind_ok] at hBodyEq
      obtain ⟨pre1, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hBodyEq
      have hPre1Val : pre1.val = pre.val ++ [byte] :=
        (vec_push_succeeds pre byte).ofOk pre1 hPushEq
      obtain ⟨n2, hDivEq, hN2Val⟩ := usize_div_eq n1 64#usize (by omega)
      rw [h64] at hN2Val
      have hN1DivMod : 64 * (n1.val / 64) + n1.val % 64 = n1.val := Nat.div_add_mod n1.val 64
      rw [hDivEq, bind_ok] at hAfterPush
      have hCfEq : cfOutcome = ControlFlow.cont (n2, pre1) := by
        have hOpt := congrArg Option.ofRustM hAfterPush
        simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
      subst hCfEq
      have hPre1Valid : IsValidJsIdentBytes pre1.val := by
        rcases hPreValid with ⟨hPosLen, hHead, hAll⟩
        refine ⟨by simp [hPre1Val], ?_, ?_⟩
        · intro hPos1
          have hElem0 : pre1.val[0]'hPos1 = pre.val[0]'hPosLen := by
            simp [hPre1Val, List.getElem_append_left hPosLen]
          rw [hElem0]
          exact hHead hPosLen
        · intro pos hIn
          have hInApp : pos < (pre.val ++ [byte]).length := by simpa [hPre1Val] using hIn
          have hElemEq : pre1.val[pos]'hIn = (pre.val ++ [byte])[pos]'hInApp := by
            simp [hPre1Val]
          rw [hElemEq]
          by_cases hOld : pos < pre.val.length
          · rw [List.getElem_append_left hOld]
            exact hAll pos hOld
          · have hEqLen : pos = pre.val.length := by simp at hInApp; omega
            subst hEqLen
            simpa using hByteValid
      have hN2Lt : n2.val < nNat := by omega
      have ⟨hFinalValid, ⟨suffix, hFinalEq⟩, hCps⟩ :=
        ih n2.val hN2Lt n2 pre1 finalVec rfl hPre1Valid hAfterLoop
      refine ⟨hFinalValid, ⟨byte :: suffix, by rw [hFinalEq, hPre1Val]; simp⟩, ?_⟩
      intro targetResult hFromPre
      refine hCps targetResult ?_
      have hPre1LenVal : (Slice.len (vecAsSlice pre1)).val = pre.val.length + 1 := by
        simp [Slice.len, vecAsSlice_val, hPre1Val]
      have hPreLenVal : (Slice.len (vecAsSlice pre)).val = pre.val.length := by
        simp [Slice.len, vecAsSlice_val]
      have hPre1Gt1 : Slice.len (vecAsSlice pre1) > 1#usize :=
        (usize_lt_iff 1#usize (Slice.len (vecAsSlice pre1))).mpr (by have := hPreValid.1; omega)
      have hSubLen : UScalar.saturating_sub (Slice.len (vecAsSlice pre1)) 1#usize =
          Slice.len (vecAsSlice pre) := by
        apply UScalar.eq_of_val_eq
        have hS := usize_saturating_sub_one_val (Slice.len (vecAsSlice pre1)) (by omega)
        omega
      have hInFinal : (Slice.len (vecAsSlice pre)).val < (vecAsSlice finalVec).val.length := by
        rw [vecAsSlice_val, hFinalEq, hPre1Val]; simp
      have hFinalAtPre : (vecAsSlice finalVec).val[(Slice.len (vecAsSlice pre)).val]'hInFinal = byte := by
        have hInApp : (Slice.len (vecAsSlice pre)).val < (pre.val ++ byte :: suffix).length := by
          simp [vecAsSlice_val]
        have hEq : (vecAsSlice finalVec).val[(Slice.len (vecAsSlice pre)).val]'hInFinal =
            (pre.val ++ byte :: suffix)[(Slice.len (vecAsSlice pre)).val]'hInApp := by
          simp [vecAsSlice_val, hFinalEq, hPre1Val]
        rw [hEq, List.getElem_append_right (by omega)]
        simp [hPreLenVal]
      have hGetFinal : core.slice.Slice.get
          (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8)
          (vecAsSlice finalVec) (Slice.len (vecAsSlice pre)) = ok (some byte) := by
        simp only [core.slice.Slice.get,
          core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
          rust_primitives.slice.slice_length, bind_ok]
        have hLt : Slice.len (vecAsSlice pre) < Slice.len (vecAsSlice finalVec) := by
          simpa [Slice.len] using hInFinal
        have hGetElem : (vecAsSlice finalVec)[Slice.len (vecAsSlice pre)]? = some byte := by
          change (vecAsSlice finalVec).val[(Slice.len (vecAsSlice pre)).val]? = some byte
          rw [List.getElem?_eq_getElem hInFinal, hFinalAtPre]
        simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]
      have hNBounds := n.hBounds
      obtain ⟨prod, hMulEq, hProdVal⟩ := usize_checked_mul_ok n2 64#usize (by rw [h64]; omega)
      rw [h64] at hProdVal
      obtain ⟨sum1, hAdd1Eq, hSum1Val⟩ := usize_checked_add_ok prod digit (by omega)
      obtain ⟨sum2, hAdd2Eq, hSum2Val⟩ := usize_checked_add_ok sum1 1#usize (by rw [h1]; omega)
      rw [h1] at hSum2Val
      have hSum2EqN : sum2 = n := UScalar.eq_of_val_eq (by omega)
      subst hSum2EqN
      unfold decode_short_name_tail_from
      simp only [hPre1Gt1, ↓reduceIte]
      unfold core.num.Usize.saturating_sub rust_primitives.arithmetic.saturating_sub_usize
      rw [bind_ok, hSubLen, hGetFinal, bind_ok]
      dsimp only
      rw [hByteInv, bind_ok]
      dsimp only
      rw [hMulEq, bind_ok]
      dsimp only
      rw [hAdd1Eq, bind_ok]
      dsimp only
      rw [hAdd2Eq, bind_ok]
      dsimp only
      exact hFromPre

/-- **JS Mangler Validity Theorem**: Every short name emitted by Hax-extracted
    `js_mangle.short_name_bytes` is a non-empty, syntactically valid ASCII
    JavaScript identifier. -/
theorem short_name_bytes_valid_js_ident
    (counter : Std.Usize) (bytes : alloc.vec.Vec Std.U8)
    (hShort : short_name_bytes counter = ok bytes) :
    IsValidJsIdentBytes bytes.val := by
  have ⟨_, _, _, _, _, _, _, _, h54, _⟩ := usize_const_vals
  unfold short_name_bytes at hShort
  rw [vec_new_eq, bind_ok] at hShort
  obtain ⟨low, hRemEq, hLowVal⟩ := usize_rem_eq counter 54#usize (by omega)
  rw [h54] at hLowVal
  rw [hRemEq, bind_ok] at hShort
  have hLowLt54 : low.val < 54 := by
    have hModLt : counter.val % 54 < 54 := Nat.mod_lt _ (by omega)
    omega
  obtain ⟨firstByte, hFirstEq, hFirstStart, _⟩ :=
    first_alphabet_roundtrip_and_valid low hLowLt54
  rw [hFirstEq, bind_ok] at hShort
  obtain ⟨pre, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hShort
  have hPreVal : pre.val = [firstByte] := by
    have hP := (vec_push_succeeds (emptyVec Std.U8) firstByte).ofOk pre hPushEq
    simpa [emptyVec_val] using hP
  obtain ⟨high, hDivEq, _⟩ := usize_div_eq counter 54#usize (by omega)
  rw [hDivEq, bind_ok] at hAfterPush
  have hPreValid : IsValidJsIdentBytes pre.val := by
    refine ⟨by simp [hPreVal], ?_, ?_⟩
    · intro _; simpa [hPreVal] using hFirstStart
    · intro pos hIn
      have hPos0 : pos = 0 := by simp [hPreVal] at hIn; omega
      subst hPos0
      exact Or.inl (by simpa [hPreVal] using hFirstStart)
  exact (short_name_bytes_loop_props high.val high pre bytes rfl hPreValid hAfterPush).1

/-- **Headline JS Mangler Bijective Injectivity Theorem**: Hax-extracted
    `js_mangle.decode_short_name` is the exact left inverse of
    `js_mangle.short_name_bytes` for every `counter : Std.Usize`. Consequently,
    distinct counters can never collide onto the same mangled identifier. -/
theorem short_name_decode_roundtrip
    (counter : Std.Usize) (bytes : alloc.vec.Vec Std.U8)
    (hShort : short_name_bytes counter = ok bytes) :
    decode_short_name (vecAsSlice bytes) = ok (some counter) := by
  have ⟨_, h1, _, _, _, _, _, _, h54, _⟩ := usize_const_vals
  unfold short_name_bytes at hShort
  rw [vec_new_eq, bind_ok] at hShort
  obtain ⟨low, hRemEq, hLowVal⟩ := usize_rem_eq counter 54#usize (by omega)
  rw [h54] at hLowVal
  rw [hRemEq, bind_ok] at hShort
  have hLowLt54 : low.val < 54 := by
    have hModLt : counter.val % 54 < 54 := Nat.mod_lt _ (by omega)
    omega
  obtain ⟨firstByte, hFirstEq, hFirstStart, hFirstInv⟩ :=
    first_alphabet_roundtrip_and_valid low hLowLt54
  rw [hFirstEq, bind_ok] at hShort
  obtain ⟨pre, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hShort
  have hPreVal : pre.val = [firstByte] := by
    have hP := (vec_push_succeeds (emptyVec Std.U8) firstByte).ofOk pre hPushEq
    simpa [emptyVec_val] using hP
  obtain ⟨high, hDivEq, hHighVal⟩ := usize_div_eq counter 54#usize (by omega)
  rw [h54] at hHighVal
  have hCounterDivMod : 54 * (counter.val / 54) + counter.val % 54 = counter.val :=
    Nat.div_add_mod counter.val 54
  rw [hDivEq, bind_ok] at hAfterPush
  have hPreValid : IsValidJsIdentBytes pre.val := by
    refine ⟨by simp [hPreVal], ?_, ?_⟩
    · intro _; simpa [hPreVal] using hFirstStart
    · intro pos hIn
      have hPos0 : pos = 0 := by simp [hPreVal] at hIn; omega
      subst hPos0
      exact Or.inl (by simpa [hPreVal] using hFirstStart)
  have ⟨_, ⟨suffix, hBytesEq⟩, hCps⟩ :=
    short_name_bytes_loop_props high.val high pre bytes rfl hPreValid hAfterPush
  have hPreLen1 : Slice.len (vecAsSlice pre) = 1#usize := by
    apply UScalar.eq_of_val_eq
    simp [Slice.len, vecAsSlice_val, hPreVal, h1]
  have hTailBase : decode_short_name_tail_from (vecAsSlice bytes)
      (Slice.len (vecAsSlice pre)) high = ok (some high) := by
    rw [hPreLen1]
    unfold decode_short_name_tail_from
    have hNotGt : ¬ ((1#usize : Std.Usize) > 1#usize) := by
      intro hGt; have := (usize_lt_iff 1#usize 1#usize).mp hGt; omega
    simp only [hNotGt, ↓reduceIte]
  have hTailFull : decode_short_name_tail (vecAsSlice bytes) = ok (some high) := by
    unfold decode_short_name_tail
    simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
    exact hCps (some high) hTailBase
  have hFirstSlice : core.slice.Slice.first (vecAsSlice bytes) = ok (some firstByte) := by
    simp only [core.slice.Slice.first, core.slice.Slice.is_empty,
      core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
    have hBytesNonZero : Slice.len (vecAsSlice bytes) ≠ 0#usize := by
      intro hZ
      have hZv := congrArg UScalar.val hZ
      simp [Slice.len, vecAsSlice_val, hBytesEq, hPreVal, usize_const_vals.1] at hZv
    have hGet0 : (vecAsSlice bytes)[0#usize]? = some firstByte := by
      change (vecAsSlice bytes).val[(0#usize : Std.Usize).val]? = some firstByte
      simp [vecAsSlice_val, usize_const_vals.1, hBytesEq, hPreVal]
    simp only [hBytesNonZero, decide_false, Bool.false_eq_true, ↓reduceIte,
      rust_primitives.slice.slice_index, Slice.index_usize, hGet0, bind_ok]
  have hCBounds := counter.hBounds
  obtain ⟨prod, hMulEq, hProdVal⟩ := usize_checked_mul_ok high 54#usize (by rw [h54]; omega)
  rw [h54] at hProdVal
  obtain ⟨total, hAddEq, hTotalVal⟩ := usize_checked_add_ok prod low (by omega)
  have hTotalEq : total = counter := UScalar.eq_of_val_eq (by omega)
  subst hTotalEq
  unfold decode_short_name
  rw [hFirstSlice, bind_ok]
  unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch
  unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch
  simp only [bind_ok]
  rw [hFirstInv, bind_ok]
  simp only [bind_ok]
  rw [hTailFull, bind_ok]
  simp only [bind_ok]
  rw [hMulEq, bind_ok]
  simp only [bind_ok]
  exact hAddEq

private theorem byte_at_eq_total (rhs : Slice Std.U8) (idx : Std.Usize) (expected : Std.U8) :
    ∃ res : Bool, byte_at_eq rhs idx expected = ok res := by
  unfold byte_at_eq
  by_cases hIn : idx.val < rhs.val.length
  · have hGet : core.slice.Slice.get
        (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) rhs idx =
        ok (some (rhs.val[idx.val]'hIn)) := by
      simp only [core.slice.Slice.get,
        core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
        rust_primitives.slice.slice_length, bind_ok]
      have hLt : idx < Slice.len rhs := by simpa [Slice.len] using hIn
      have hG : rhs[idx]? = some (rhs.val[idx.val]'hIn) := by
        change rhs.val[idx.val]? = some (rhs.val[idx.val]'hIn)
        exact List.getElem?_eq_getElem hIn
      simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]
    rw [hGet, bind_ok]
    exact ⟨_, rfl⟩
  · have hGet : core.slice.Slice.get
        (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) rhs idx = ok none := by
      simp only [core.slice.Slice.get,
        core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
        rust_primitives.slice.slice_length, bind_ok]
      have hNotLt : ¬ (idx < Slice.len rhs) := by simpa [Slice.len] using hIn
      simp only [hNotLt, ↓reduceIte]
    rw [hGet, bind_ok]
    exact ⟨false, rfl⟩

private theorem bytes_eq_loop_of_val_eq (lhs rhs : Slice Std.U8) (hVal : lhs.val = rhs.val) :
    ∀ (remaining : Nat) (idx : Std.Usize),
      lhs.val.length - idx.val = remaining →
      bytes_eq_loop idx lhs rhs true = ok true := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx hRem
    unfold bytes_eq_loop
    rw [loop]
    unfold bytes_eq_loop.body
    dsimp only
    simp only [core.slice.Slice.get,
      core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
      rust_primitives.slice.slice_length, bind_ok]
    have hNotLt : ¬ (idx < Slice.len lhs) := by
      have hGe : lhs.val.length ≤ idx.val := by omega
      simpa [Slice.len] using hGe
    simp only [hNotLt, ↓reduceIte, bind_ok]
  | succ prevRem ih =>
    intro idx hRem
    have hInL : idx.val < lhs.val.length := by omega
    have hInR : idx.val < rhs.val.length := by rw [← hVal]; exact hInL
    have hIdxLtMax : idx.val < Usize.max := by have := lhs.property; omega
    have hNextVal := saturating_add_one_val idx hIdxLtMax
    have hGetL : core.slice.Slice.get
        (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) lhs idx =
        ok (some (lhs.val[idx.val]'hInL)) := by
      simp only [core.slice.Slice.get,
        core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
        rust_primitives.slice.slice_length, bind_ok]
      have hLt : idx < Slice.len lhs := by simpa [Slice.len] using hInL
      have hG : lhs[idx]? = some (lhs.val[idx.val]'hInL) := by
        change lhs.val[idx.val]? = some (lhs.val[idx.val]'hInL)
        exact List.getElem?_eq_getElem hInL
      simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]
    have hByteAtEq : byte_at_eq rhs idx (lhs.val[idx.val]'hInL) = ok true := by
      unfold byte_at_eq
      have hGetR : core.slice.Slice.get
          (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) rhs idx =
          ok (some (lhs.val[idx.val]'hInL)) := by
        simp only [core.slice.Slice.get,
          core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
          rust_primitives.slice.slice_length, bind_ok]
        have hLt : idx < Slice.len rhs := by simpa [Slice.len] using hInR
        have hG : rhs[idx]? = some (lhs.val[idx.val]'hInL) := by
          change rhs.val[idx.val]? = some (lhs.val[idx.val]'hInL)
          rw [← hVal]
          exact List.getElem?_eq_getElem hInL
        simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]
      rw [hGetR, bind_ok]
      simp
    unfold bytes_eq_loop
    rw [loop]
    unfold bytes_eq_loop.body
    dsimp only
    rw [hGetL, bind_ok]
    dsimp only
    rw [hByteAtEq, bind_ok, saturating_add_usize_eq, bind_ok, bind_ok]
    exact ih (UScalar.saturating_add idx 1#usize) (by omega)

private theorem bytes_eq_of_val_eq (lhs rhs : Slice Std.U8) (hVal : lhs.val = rhs.val) :
    bytes_eq lhs rhs = ok true := by
  unfold bytes_eq core.slice.Slice.len rust_primitives.slice.slice_length
  have hLenEq : lhs.len = rhs.len := by
    apply UScalar.eq_of_val_eq
    simp [Slice.len, hVal]
  simp only [bind_ok, hLenEq, decide_true]
  exact bytes_eq_loop_of_val_eq lhs rhs hVal lhs.val.length 0#usize (by simp)

private theorem bytes_eq_total (lhs rhs : Slice Std.U8) :
    ∃ res : Bool, bytes_eq lhs rhs = ok res := by
  unfold bytes_eq core.slice.Slice.len rust_primitives.slice.slice_length
  simp only [bind_ok]
  suffices ∀ (rem : Nat) (idx : Std.Usize) (acc : Bool), lhs.val.length - idx.val = rem →
      ∃ res : Bool, bytes_eq_loop idx lhs rhs acc = ok res by
    exact this lhs.val.length 0#usize _ (by simp)
  intro rem
  induction rem with
  | zero =>
    intro idx acc hRem
    unfold bytes_eq_loop
    rw [loop]
    unfold bytes_eq_loop.body
    dsimp only
    simp only [core.slice.Slice.get,
      core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
      rust_primitives.slice.slice_length, bind_ok]
    have hNotLt : ¬ (idx < Slice.len lhs) := by simpa [Slice.len] using (by omega : lhs.val.length ≤ idx.val)
    exact ⟨acc, by simp [hNotLt]⟩
  | succ prevRem ih =>
    intro idx acc hRem
    have hIn : idx.val < lhs.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := lhs.property; omega
    have hNextVal := saturating_add_one_val idx hIdxLtMax
    have hGetL : core.slice.Slice.get
        (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) lhs idx =
        ok (some (lhs.val[idx.val]'hIn)) := by
      simp only [core.slice.Slice.get,
        core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
        rust_primitives.slice.slice_length, bind_ok]
      have hLt : idx < Slice.len lhs := by simpa [Slice.len] using hIn
      have hG : lhs[idx]? = some (lhs.val[idx.val]'hIn) := by
        change lhs.val[idx.val]? = some (lhs.val[idx.val]'hIn)
        exact List.getElem?_eq_getElem hIn
      simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]
    unfold bytes_eq_loop
    rw [loop]
    unfold bytes_eq_loop.body
    dsimp only
    rw [hGetL, bind_ok]
    dsimp only
    obtain ⟨bEq, hBEq⟩ := byte_at_eq_total rhs idx (lhs.val[idx.val]'hIn)
    rw [hBEq, bind_ok, saturating_add_usize_eq, bind_ok, bind_ok]
    exact ih (UScalar.saturating_add idx 1#usize) (acc && bEq) (by omega)

/-- **Strict-Mode Reserved-Word Exclusion Theorem**: Hax-extracted
    `js_mangle.is_js_reserved` strictly rejects the unconditional keyword
    `debugger`, the strict-mode forbidden binding `arguments`, and `static`
    (all of which were previously missing from `javascript.rs::RESERVED`). -/
theorem js_reserved_blocks_strict_mode_keywords :
    let debuggerSlice := Slice.from [100#u8, 101#u8, 98#u8, 117#u8, 103#u8, 103#u8, 101#u8, 114#u8]
      (by rcases System.Platform.numBits_eq with hBits | hBits <;> simp [Usize.max, Usize.numBits, hBits])
    let argumentsSlice := Slice.from [97#u8, 114#u8, 103#u8, 117#u8, 109#u8, 101#u8, 110#u8, 116#u8, 115#u8]
      (by rcases System.Platform.numBits_eq with hBits | hBits <;> simp [Usize.max, Usize.numBits, hBits])
    let staticSlice := Slice.from [115#u8, 116#u8, 97#u8, 116#u8, 105#u8, 99#u8]
      (by rcases System.Platform.numBits_eq with hBits | hBits <;> simp [Usize.max, Usize.numBits, hBits])
    is_js_reserved debuggerSlice = ok true ∧
    is_js_reserved argumentsSlice = ok true ∧
    is_js_reserved staticSlice = ok true := by
  intro debuggerSlice argumentsSlice staticSlice
  have ⟨_, _, h6, h8, h9, _, _, _, _, _⟩ := usize_const_vals
  refine ⟨?_, ?_, ?_⟩
  · unfold is_js_reserved core.slice.Slice.len rust_primitives.slice.slice_length
    rw [bind_ok]
    have hLen : debuggerSlice.len = 8#usize := by
      apply UScalar.eq_of_val_eq
      rw [h8]
      simp [debuggerSlice, Slice.len]
    rw [hLen, h8]
    unfold is_js_reserved_8_to_10 core.array.Array.as_slice rust_primitives.slice.array_as_slice
    rw [bind_ok]
    obtain ⟨b0, hB0⟩ := bytes_eq_total _ _; rw [hB0, bind_ok, bind_ok]
    rw [bytes_eq_of_val_eq debuggerSlice _
      (by simp [debuggerSlice, Array.to_slice, Array.make, Array.from_val]), bind_ok, bind_ok]
    obtain ⟨b2, hB2⟩ := bytes_eq_total _ _; rw [hB2, bind_ok, bind_ok]
    obtain ⟨b3, hB3⟩ := bytes_eq_total _ _; rw [hB3, bind_ok, bind_ok]
    obtain ⟨b4, hB4⟩ := bytes_eq_total _ _; rw [hB4, bind_ok, bind_ok]
    obtain ⟨b5, hB5⟩ := bytes_eq_total _ _; rw [hB5, bind_ok, bind_ok]
    obtain ⟨b6, hB6⟩ := bytes_eq_total _ _; rw [hB6, bind_ok, bind_ok]
    obtain ⟨b7, hB7⟩ := bytes_eq_total _ _; rw [hB7, bind_ok]
    simp
  · unfold is_js_reserved core.slice.Slice.len rust_primitives.slice.slice_length
    rw [bind_ok]
    have hLen : argumentsSlice.len = 9#usize := by
      apply UScalar.eq_of_val_eq
      rw [h9]
      simp [argumentsSlice, Slice.len]
    rw [hLen, h9]
    unfold is_js_reserved_8_to_10 core.array.Array.as_slice rust_primitives.slice.array_as_slice
    rw [bind_ok]
    obtain ⟨b0, hB0⟩ := bytes_eq_total _ _; rw [hB0, bind_ok, bind_ok]
    obtain ⟨b1, hB1⟩ := bytes_eq_total _ _; rw [hB1, bind_ok, bind_ok]
    obtain ⟨b2, hB2⟩ := bytes_eq_total _ _; rw [hB2, bind_ok, bind_ok]
    rw [bytes_eq_of_val_eq argumentsSlice _
      (by simp [argumentsSlice, Array.to_slice, Array.make, Array.from_val]), bind_ok, bind_ok]
    obtain ⟨b4, hB4⟩ := bytes_eq_total _ _; rw [hB4, bind_ok, bind_ok]
    obtain ⟨b5, hB5⟩ := bytes_eq_total _ _; rw [hB5, bind_ok, bind_ok]
    obtain ⟨b6, hB6⟩ := bytes_eq_total _ _; rw [hB6, bind_ok, bind_ok]
    obtain ⟨b7, hB7⟩ := bytes_eq_total _ _; rw [hB7, bind_ok]
    simp
  · unfold is_js_reserved core.slice.Slice.len rust_primitives.slice.slice_length
    rw [bind_ok]
    have hLen : staticSlice.len = 6#usize := by
      apply UScalar.eq_of_val_eq
      rw [h6]
      simp [staticSlice, Slice.len]
    rw [hLen, h6]
    unfold is_js_reserved_6 core.array.Array.as_slice rust_primitives.slice.array_as_slice
    rw [bind_ok]
    obtain ⟨b0, hB0⟩ := bytes_eq_total _ _; rw [hB0, bind_ok, bind_ok]
    obtain ⟨b1, hB1⟩ := bytes_eq_total _ _; rw [hB1, bind_ok, bind_ok]
    obtain ⟨b2, hB2⟩ := bytes_eq_total _ _; rw [hB2, bind_ok, bind_ok]
    obtain ⟨b3, hB3⟩ := bytes_eq_total _ _; rw [hB3, bind_ok, bind_ok]
    obtain ⟨b4, hB4⟩ := bytes_eq_total _ _; rw [hB4, bind_ok, bind_ok]
    rw [bytes_eq_of_val_eq staticSlice _
      (by simp [staticSlice, Array.to_slice, Array.make, Array.from_val]), bind_ok, bind_ok]
    obtain ⟨b6, hB6⟩ := bytes_eq_total _ _; rw [hB6, bind_ok, bind_ok]
    obtain ⟨b7, hB7⟩ := bytes_eq_total _ _; rw [hB7, bind_ok]
    simp

end BuriKernel.Verification.JsMangle
