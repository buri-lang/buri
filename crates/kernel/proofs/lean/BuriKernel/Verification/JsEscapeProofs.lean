import BuriKernel.Verification.JsEscapeSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's JS String Escaping & Identifier-Byte Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.js_escape.*`), which is called directly by
`crates/js/src/compiler/backend/js/ident.rs` and `cli/src/build/hosted.rs`:

1. `is_js_ident_byte_sound`: Hax-extracted `js_escape.is_js_ident_byte` returns
   `ok true` if and only if the byte is in ASCII `[A-Za-z0-9_$]`.
2. `escape_js_string_into_safe`: Hax-extracted `js_escape.escape_js_string_into`
   appends a byte sequence to `out` that satisfies `JsStringBodySafe` — no
   unescaped `"` (and no dangling trailing `\`), no raw `\n` or `\r`, and no
   raw UTF-8 U+2028 / U+2029 byte sequences.
3. `escape_js_string_safe`: Hax-extracted `js_escape.escape_js_string_bytes`
   produces a byte vector satisfying `JsStringBodySafe`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.js_escape
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.JsEscape

private theorem ok_vec_u8_inj {leftVec rightVec : alloc.vec.Vec Std.U8}
    (hEq : (ok leftVec : RustM (alloc.vec.Vec Std.U8)) = ok rightVec) :
    leftVec = rightVec := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_cf_inj {α β : Type} {x y : ControlFlow α β}
    (hEq : (ok x : RustM (ControlFlow α β)) = ok y) :
    x = y := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem u8_vals :
    (10#u8 : Std.U8).val = 10 ∧
    (13#u8 : Std.U8).val = 13 ∧
    (34#u8 : Std.U8).val = 34 ∧
    (36#u8 : Std.U8).val = 36 ∧
    (48#u8 : Std.U8).val = 48 ∧
    (50#u8 : Std.U8).val = 50 ∧
    (56#u8 : Std.U8).val = 56 ∧
    (57#u8 : Std.U8).val = 57 ∧
    (65#u8 : Std.U8).val = 65 ∧
    (90#u8 : Std.U8).val = 90 ∧
    (92#u8 : Std.U8).val = 92 ∧
    (95#u8 : Std.U8).val = 95 ∧
    (97#u8 : Std.U8).val = 97 ∧
    (110#u8 : Std.U8).val = 110 ∧
    (114#u8 : Std.U8).val = 114 ∧
    (117#u8 : Std.U8).val = 117 ∧
    (122#u8 : Std.U8).val = 122 ∧
    (128#u8 : Std.U8).val = 128 ∧
    (168#u8 : Std.U8).val = 168 ∧
    (169#u8 : Std.U8).val = 169 ∧
    (226#u8 : Std.U8).val = 226 := by
  decide

/-- **JS Identifier-Byte Soundness Theorem**: Hax-extracted
    `js_escape.is_js_ident_byte` returns `ok true` if and only if `byte` is in
    ASCII `[A-Za-z0-9_$]`. -/
theorem is_js_ident_byte_sound (byte : Std.U8) :
    ∃ res : Bool,
      is_js_ident_byte byte = ok res ∧
      (res = true ↔ IsJsIdentByteSpec byte.val) := by
  have ⟨_, _, _, h36, h48, _, _, h57, h65, h90, _, h95, h97, _, _, _, h122, _, _, _, _⟩ := u8_vals
  unfold is_js_ident_byte IsJsIdentByteSpec
  refine ⟨_, rfl, ?_⟩
  have hEqVal : ∀ (a b : Std.U8), (a = b) ↔ a.val = b.val :=
    fun a b => ⟨congrArg UScalar.val, UScalar.eq_of_val_eq⟩
  simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq,
    ge_iff_le, UScalar.le_equiv, hEqVal,
    h36, h48, h57, h65, h90, h95, h97, h122, or_assoc]

private theorem slice_get_some (slice : Slice Std.U8) (idx : Std.Usize)
    (hIn : idx.val < slice.val.length) :
    core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) slice idx =
      ok (some (slice.val[idx.val]'hIn)) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hLt : idx < Slice.len slice := by simpa [Slice.len] using hIn
  have hG : slice[idx]? = some (slice.val[idx.val]'hIn) := by
    change slice.val[idx.val]? = some (slice.val[idx.val]'hIn)
    exact List.getElem?_eq_getElem hIn
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]

private theorem slice_get_none (slice : Slice Std.U8) (idx : Std.Usize)
    (hOut : ¬ idx.val < slice.val.length) :
    core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) slice idx =
      ok none := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hNotLt : ¬ (idx < Slice.len slice) := by simpa [Slice.len] using hOut
  simp only [hNotLt, ↓reduceIte]

private theorem saturating_add_usize_val (idx delta : Std.Usize)
    (hNoOv : idx.val + delta.val ≤ Usize.max) :
    (UScalar.saturating_add idx delta).val = idx.val + delta.val := by
  have hMax : Usize.max < 2 ^ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]
  have hMaxEq : UScalar.max UScalarTy.Usize = Usize.max := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalar.max, Usize.max, UScalarTy.numBits, Usize.numBits, hBits]
  change (BitVec.ofNat UScalarTy.Usize.numBits
    (min (UScalar.max UScalarTy.Usize) (idx.val + delta.val))).toNat = idx.val + delta.val
  rw [BitVec.toNat_ofNat, hMaxEq, Nat.min_eq_right hNoOv, Nat.mod_eq_of_lt (by omega)]

private theorem saturating_add_usize_eq_gen (idx delta : Std.Usize) :
    core.num.Usize.saturating_add idx delta = ok (UScalar.saturating_add idx delta) := by
  rfl

private theorem is_utf8_line_sep_at_sound (input : Slice Std.U8) (idx : Std.Usize)
    (hIn : idx.val < input.val.length) :
    ∃ res : Bool, is_utf8_line_sep_at input idx = ok res ∧
      (res = true ↔
        input.val[idx.val]? = some 226#u8 ∧
        input.val[idx.val + 1]? = some 128#u8 ∧
        input.val[idx.val + 2]? = some 168#u8) := by
  unfold is_utf8_line_sep_at
  rw [slice_get_some input idx hIn, bind_ok]
  have hIdxLtMax : idx.val < Usize.max := by have := input.property; omega
  have hAdd1 : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
    saturating_add_one_val idx hIdxLtMax
  by_cases h0 : input.val[idx.val]'hIn = (226#uscalar : Std.U8)
  · rw [h0]
    dsimp only
    rw [saturating_add_usize_eq_gen, bind_ok]
    by_cases hIn1 : idx.val + 1 < input.val.length
    · have hIn1' : (UScalar.saturating_add idx 1#usize).val < input.val.length := by omega
      rw [slice_get_some input (UScalar.saturating_add idx 1#usize) hIn1', bind_ok]
      have hElem1 : input.val[(UScalar.saturating_add idx 1#usize).val]'hIn1' =
          input.val[idx.val + 1]'hIn1 := by simp [hAdd1]
      rw [hElem1]
      have hAdd2 : (UScalar.saturating_add idx 2#usize).val = idx.val + 2 := by
        have h2 : (2#usize : Std.Usize).val = 2 := by decide
        have := input.property
        have hS := saturating_add_usize_val idx 2#usize (by omega)
        omega
      by_cases h1 : input.val[idx.val + 1]'hIn1 = (128#uscalar : Std.U8)
      · rw [h1]
        dsimp only
        rw [saturating_add_usize_eq_gen, bind_ok]
        by_cases hIn2 : idx.val + 2 < input.val.length
        · have hIn2' : (UScalar.saturating_add idx 2#usize).val < input.val.length := by omega
          rw [slice_get_some input (UScalar.saturating_add idx 2#usize) hIn2', bind_ok]
          have hElem2 : input.val[(UScalar.saturating_add idx 2#usize).val]'hIn2' =
              input.val[idx.val + 2]'hIn2 := by simp [hAdd2]
          rw [hElem2]
          by_cases h2 : input.val[idx.val + 2]'hIn2 = (168#uscalar : Std.U8)
          · rw [h2]
            refine ⟨true, rfl, ?_⟩
            simp [List.getElem?_eq_getElem hIn, List.getElem?_eq_getElem hIn1,
              List.getElem?_eq_getElem hIn2, h0, h1, h2]
            exact ⟨rfl, rfl, rfl⟩
          · refine ⟨false, ?_, ?_⟩
            · revert h2; generalize input.val[idx.val + 2]'hIn2 = b; intro h2
              split <;> simp_all
            · have h2' : input.val[idx.val + 2]'hIn2 ≠ 168#u8 := h2
              simp [List.getElem?_eq_getElem hIn2, h2']
        · have hOut2 : ¬ (UScalar.saturating_add idx 2#usize).val < input.val.length := by omega
          rw [slice_get_none input (UScalar.saturating_add idx 2#usize) hOut2, bind_ok]
          refine ⟨false, rfl, ?_⟩
          have hNone2 : input.val[idx.val + 2]? = none := List.getElem?_eq_none (by omega)
          simp [hNone2]
      · refine ⟨false, ?_, ?_⟩
        · revert h1; generalize input.val[idx.val + 1]'hIn1 = b; intro h1
          split <;> simp_all
        · have h1' : input.val[idx.val + 1]'hIn1 ≠ 128#u8 := h1
          simp [List.getElem?_eq_getElem hIn1, h1']
    · have hOut1 : ¬ (UScalar.saturating_add idx 1#usize).val < input.val.length := by omega
      rw [slice_get_none input (UScalar.saturating_add idx 1#usize) hOut1, bind_ok]
      refine ⟨false, rfl, ?_⟩
      have hNone1 : input.val[idx.val + 1]? = none := List.getElem?_eq_none (by omega)
      simp [hNone1]
  · refine ⟨false, ?_, ?_⟩
    · revert h0; generalize input.val[idx.val]'hIn = b; intro h0
      split <;> simp_all
    · have h0' : input.val[idx.val]'hIn ≠ 226#u8 := h0
      simp [List.getElem?_eq_getElem hIn, h0']

private theorem is_utf8_para_sep_at_sound (input : Slice Std.U8) (idx : Std.Usize)
    (hIn : idx.val < input.val.length) :
    ∃ res : Bool, is_utf8_para_sep_at input idx = ok res ∧
      (res = true ↔
        input.val[idx.val]? = some 226#u8 ∧
        input.val[idx.val + 1]? = some 128#u8 ∧
        input.val[idx.val + 2]? = some 169#u8) := by
  unfold is_utf8_para_sep_at
  rw [slice_get_some input idx hIn, bind_ok]
  have hIdxLtMax : idx.val < Usize.max := by have := input.property; omega
  have hAdd1 : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
    saturating_add_one_val idx hIdxLtMax
  by_cases h0 : input.val[idx.val]'hIn = (226#uscalar : Std.U8)
  · rw [h0]
    dsimp only
    rw [saturating_add_usize_eq_gen, bind_ok]
    by_cases hIn1 : idx.val + 1 < input.val.length
    · have hIn1' : (UScalar.saturating_add idx 1#usize).val < input.val.length := by omega
      rw [slice_get_some input (UScalar.saturating_add idx 1#usize) hIn1', bind_ok]
      have hElem1 : input.val[(UScalar.saturating_add idx 1#usize).val]'hIn1' =
          input.val[idx.val + 1]'hIn1 := by simp [hAdd1]
      rw [hElem1]
      have hAdd2 : (UScalar.saturating_add idx 2#usize).val = idx.val + 2 := by
        have h2 : (2#usize : Std.Usize).val = 2 := by decide
        have := input.property
        have hS := saturating_add_usize_val idx 2#usize (by omega)
        omega
      by_cases h1 : input.val[idx.val + 1]'hIn1 = (128#uscalar : Std.U8)
      · rw [h1]
        dsimp only
        rw [saturating_add_usize_eq_gen, bind_ok]
        by_cases hIn2 : idx.val + 2 < input.val.length
        · have hIn2' : (UScalar.saturating_add idx 2#usize).val < input.val.length := by omega
          rw [slice_get_some input (UScalar.saturating_add idx 2#usize) hIn2', bind_ok]
          have hElem2 : input.val[(UScalar.saturating_add idx 2#usize).val]'hIn2' =
              input.val[idx.val + 2]'hIn2 := by simp [hAdd2]
          rw [hElem2]
          by_cases h2 : input.val[idx.val + 2]'hIn2 = (169#uscalar : Std.U8)
          · rw [h2]
            refine ⟨true, rfl, ?_⟩
            simp [List.getElem?_eq_getElem hIn, List.getElem?_eq_getElem hIn1,
              List.getElem?_eq_getElem hIn2, h0, h1, h2]
            exact ⟨rfl, rfl, rfl⟩
          · refine ⟨false, ?_, ?_⟩
            · revert h2; generalize input.val[idx.val + 2]'hIn2 = b; intro h2
              split <;> simp_all
            · have h2' : input.val[idx.val + 2]'hIn2 ≠ 169#u8 := h2
              simp [List.getElem?_eq_getElem hIn2, h2']
        · have hOut2 : ¬ (UScalar.saturating_add idx 2#usize).val < input.val.length := by omega
          rw [slice_get_none input (UScalar.saturating_add idx 2#usize) hOut2, bind_ok]
          refine ⟨false, rfl, ?_⟩
          have hNone2 : input.val[idx.val + 2]? = none := List.getElem?_eq_none (by omega)
          simp [hNone2]
      · refine ⟨false, ?_, ?_⟩
        · revert h1; generalize input.val[idx.val + 1]'hIn1 = b; intro h1
          split <;> simp_all
        · have h1' : input.val[idx.val + 1]'hIn1 ≠ 128#u8 := h1
          simp [List.getElem?_eq_getElem hIn1, h1']
    · have hOut1 : ¬ (UScalar.saturating_add idx 1#usize).val < input.val.length := by omega
      rw [slice_get_none input (UScalar.saturating_add idx 1#usize) hOut1, bind_ok]
      refine ⟨false, rfl, ?_⟩
      have hNone1 : input.val[idx.val + 1]? = none := List.getElem?_eq_none (by omega)
      simp [hNone1]
  · refine ⟨false, ?_, ?_⟩
    · revert h0; generalize input.val[idx.val]'hIn = b; intro h0
      split <;> simp_all
    · have h0' : input.val[idx.val]'hIn ≠ 226#u8 := h0
      simp [List.getElem?_eq_getElem hIn, h0']

private theorem no_unescaped_quote_append (left right : List Std.U8) :
    NoUnescapedQuote left false →
    NoUnescapedQuote right false →
    NoUnescapedQuote (left ++ right) false := by
  suffices ∀ (esc : Bool),
      NoUnescapedQuote left esc →
      NoUnescapedQuote right false →
      NoUnescapedQuote (left ++ right) esc from this false
  induction left with
  | nil =>
    intro esc hL hR
    cases esc
    · simpa using hR
    · simp [NoUnescapedQuote] at hL
  | cons b bs ih =>
    intro esc hL hR
    cases esc
    · simp only [List.cons_append, NoUnescapedQuote] at hL ⊢
      split at hL
      · exact False.elim hL
      · split at hL
        · simp_all [ih true hL hR]
        · simp_all [ih false hL hR]
    · simp only [List.cons_append, NoUnescapedQuote] at hL ⊢
      exact ih false hL hR

private theorem no_raw_lf_append (left right : List Std.U8)
    (hL : NoRawLf left) (hR : NoRawLf right) :
    NoRawLf (left ++ right) := by
  intro pos hIn
  by_cases hLeft : pos < left.length
  · rw [List.getElem_append_left hLeft]
    exact hL pos hLeft
  · have hRight : pos - left.length < right.length := by simp at hIn; omega
    rw [List.getElem_append_right (Nat.le_of_not_lt hLeft)]
    exact hR (pos - left.length) hRight

private theorem no_raw_cr_append (left right : List Std.U8)
    (hL : NoRawCr left) (hR : NoRawCr right) :
    NoRawCr (left ++ right) := by
  intro pos hIn
  by_cases hLeft : pos < left.length
  · rw [List.getElem_append_left hLeft]
    exact hL pos hLeft
  · have hRight : pos - left.length < right.length := by simp at hIn; omega
    rw [List.getElem_append_right (Nat.le_of_not_lt hLeft)]
    exact hR (pos - left.length) hRight

private def LoopInv (input : List Std.U8) (idx : Nat) (acc : List Std.U8) : Prop :=
  JsStringBodySafe acc ∧
  (∀ (h2 : 2 ≤ acc.length),
    (acc[acc.length - 2]'(by omega)).val = 226 →
    (acc[acc.length - 1]'(by omega)).val = 128 →
    input[idx]? ≠ some 168#u8 ∧ input[idx]? ≠ some 169#u8) ∧
  (∀ (h1 : 1 ≤ acc.length),
    (acc[acc.length - 1]'(by omega)).val = 226 →
    ¬ (input[idx]? = some 128#u8 ∧
       (input[idx + 1]? = some 168#u8 ∨ input[idx + 1]? = some 169#u8)))

private theorem loop_inv_append_ascii_token (input : List Std.U8) (idx nextIdx : Nat)
    (acc tok : List Std.U8)
    (hInv : LoopInv input idx acc)
    (hNonEmpty : 0 < tok.length)
    (hQuote : NoUnescapedQuote tok false)
    (hLf : NoRawLf tok)
    (hCr : NoRawCr tok)
    (hAscii : ∀ pos (hIn : pos < tok.length), (tok[pos]'hIn).val < 128) :
    LoopInv input nextIdx (acc ++ tok) := by
  rcases hInv with ⟨⟨hAccQ, hAccLf, hAccCr, hAccSep⟩, _, _⟩
  refine ⟨⟨no_unescaped_quote_append acc tok hAccQ hQuote,
    no_raw_lf_append acc tok hAccLf hLf,
    no_raw_cr_append acc tok hAccCr hCr,
    ?_⟩, ?_, ?_⟩
  · intro pos hIn ⟨h0, h1, h2⟩
    by_cases hAllLeft : pos + 2 < acc.length
    · apply hAccSep pos hAllLeft
      refine ⟨?_, ?_, ?_⟩
      · simpa [List.getElem_append_left (by omega : pos < acc.length)] using h0
      · simpa [List.getElem_append_left (by omega : pos + 1 < acc.length)] using h1
      · simpa [List.getElem_append_left hAllLeft] using h2
    · have hGe : acc.length ≤ pos + 2 := by omega
      have hTokIdx : pos + 2 - acc.length < tok.length := by simp at hIn; omega
      rw [List.getElem_append_right hGe] at h2
      have hLt := hAscii (pos + 2 - acc.length) hTokIdx
      omega
  · intro h2 _ hLast
    have hGe : acc.length ≤ (acc ++ tok).length - 1 := by simp; omega
    have hTokIdx : (acc ++ tok).length - 1 - acc.length < tok.length := by simp; omega
    rw [List.getElem_append_right hGe] at hLast
    have hLt := hAscii ((acc ++ tok).length - 1 - acc.length) hTokIdx
    omega
  · intro h1 hLast
    have hGe : acc.length ≤ (acc ++ tok).length - 1 := by simp; omega
    have hTokIdx : (acc ++ tok).length - 1 - acc.length < tok.length := by simp; omega
    rw [List.getElem_append_right hGe] at hLast
    have hLt := hAscii ((acc ++ tok).length - 1 - acc.length) hTokIdx
    omega

private theorem loop_inv_append_passthrough (input : List Std.U8) (idx : Nat)
    (hIn : idx < input.length) (acc : List Std.U8) (byte : Std.U8)
    (hByteEq : byte = input[idx]'hIn)
    (hInv : LoopInv input idx acc)
    (hNe92 : byte.val ≠ 92)
    (hNe34 : byte.val ≠ 34)
    (hNe10 : byte.val ≠ 10)
    (hNe13 : byte.val ≠ 13)
    (hNotLine : ¬ (input[idx]? = some 226#u8 ∧ input[idx + 1]? = some 128#u8 ∧ input[idx + 2]? = some 168#u8))
    (hNotPara : ¬ (input[idx]? = some 226#u8 ∧ input[idx + 1]? = some 128#u8 ∧ input[idx + 2]? = some 169#u8)) :
    LoopInv input (idx + 1) (acc ++ [byte]) := by
  have ⟨_, _, _, _, _, _, _, _, _, _, _, _, _, _, _, _, _, h128, h168, h169, h226⟩ := u8_vals
  rcases hInv with ⟨⟨hAccQ, hAccLf, hAccCr, hAccSep⟩, hTrail2, hTrail1⟩
  have hTokQ : NoUnescapedQuote [byte] false := by
    simp [NoUnescapedQuote, hNe34, hNe92]
  have hTokLf : NoRawLf [byte] := by
    intro pos hP; have h0 : pos = 0 := by simp at hP; omega
    subst h0; simpa using hNe10
  have hTokCr : NoRawCr [byte] := by
    intro pos hP; have h0 : pos = 0 := by simp at hP; omega
    subst h0; simpa using hNe13
  refine ⟨⟨no_unescaped_quote_append acc [byte] hAccQ hTokQ,
    no_raw_lf_append acc [byte] hAccLf hTokLf,
    no_raw_cr_append acc [byte] hAccCr hTokCr,
    ?_⟩, ?_, ?_⟩
  · intro pos hPosIn ⟨h0, h1, h2⟩
    by_cases hAllLeft : pos + 2 < acc.length
    · apply hAccSep pos hAllLeft
      refine ⟨?_, ?_, ?_⟩
      · simpa [List.getElem_append_left (by omega : pos < acc.length)] using h0
      · simpa [List.getElem_append_left (by omega : pos + 1 < acc.length)] using h1
      · simpa [List.getElem_append_left hAllLeft] using h2
    · have hEqLen : pos + 2 = acc.length := by simp at hPosIn; omega
      have hGe2 : 2 ≤ acc.length := by omega
      have hPos0 : pos = acc.length - 2 := by omega
      have hPos1 : pos + 1 = acc.length - 1 := by omega
      rw [List.getElem_append_left (by omega : pos < acc.length)] at h0
      rw [List.getElem_append_left (by omega : pos + 1 < acc.length)] at h1
      rw [List.getElem_append_right (by omega : acc.length ≤ pos + 2)] at h2
      have hByte2 : byte.val = 168 ∨ byte.val = 169 := by
        simpa [hEqLen] using h2
      have hPrev0 : (acc[acc.length - 2]'(by omega)).val = 226 := by
        simpa [hPos0] using h0
      have hPrev1 : (acc[acc.length - 1]'(by omega)).val = 128 := by
        simpa [hPos1] using h1
      have ⟨hNo168, hNo169⟩ := hTrail2 hGe2 hPrev0 hPrev1
      have hAtIdx : input[idx]? = some byte := by
        rw [List.getElem?_eq_getElem hIn, hByteEq]
      rcases hByte2 with hB | hB
      · apply hNo168
        rw [hAtIdx]; congr 1; apply UScalar.eq_of_val_eq; omega
      · apply hNo169
        rw [hAtIdx]; congr 1; apply UScalar.eq_of_val_eq; omega
  · intro hLen2 hPrev2 hLast1
    have hGe1 : 1 ≤ acc.length := by simp at hLen2; omega
    have hIdx2 : (acc ++ [byte]).length - 2 = acc.length - 1 := by simp
    have hIdx1 : (acc ++ [byte]).length - 1 = acc.length := by simp
    rw [List.getElem_append_left (by omega : (acc ++ [byte]).length - 2 < acc.length)] at hPrev2
    rw [List.getElem_append_right (by omega : acc.length ≤ (acc ++ [byte]).length - 1)] at hLast1
    have hAccLast : (acc[acc.length - 1]'(by omega)).val = 226 := by
      simpa [hIdx2] using hPrev2
    have hByte128 : byte.val = 128 := by simpa [hIdx1] using hLast1
    have hAtIdx128 : input[idx]? = some 128#u8 := by
      rw [List.getElem?_eq_getElem hIn, ← hByteEq]
      congr 1; apply UScalar.eq_of_val_eq; omega
    have hNot := hTrail1 hGe1 hAccLast
    constructor
    · intro h168; exact hNot ⟨hAtIdx128, Or.inl h168⟩
    · intro h169; exact hNot ⟨hAtIdx128, Or.inr h169⟩
  · intro _ hLast1 ⟨hNext128, hNext1689⟩
    have hIdx1 : (acc ++ [byte]).length - 1 = acc.length := by simp
    rw [List.getElem_append_right (by omega : acc.length ≤ (acc ++ [byte]).length - 1)] at hLast1
    have hByte226 : byte.val = 226 := by simpa [hIdx1] using hLast1
    have hAtIdx226 : input[idx]? = some 226#u8 := by
      rw [List.getElem?_eq_getElem hIn, ← hByteEq]
      congr 1; apply UScalar.eq_of_val_eq; omega
    rcases hNext1689 with h168 | h169
    · exact hNotLine ⟨hAtIdx226, hNext128, h168⟩
    · exact hNotPara ⟨hAtIdx226, hNext128, h169⟩

private theorem escape_js_string_into_loop_safe (input : Slice Std.U8) (initOut : alloc.vec.Vec Std.U8) :
    ∀ (rem : Nat) (idx : Std.Usize) (out finalOut : alloc.vec.Vec Std.U8) (acc : List Std.U8),
      input.val.length - idx.val = rem →
      out.val = initOut.val ++ acc →
      LoopInv input.val idx.val acc →
      escape_js_string_into_loop idx input out = ok finalOut →
      ∃ appended : List Std.U8, finalOut.val = initOut.val ++ appended ∧ JsStringBodySafe appended := by
  intro rem
  induction rem using Nat.strong_induction_on with
  | _ rem ih =>
    intro idx out finalOut acc hRem hOutEq hInv hLoop
    have ⟨h10, h13, h34, _, h48, h50, h56, h57, _, _, h92, _, _, h110, h114, h117, _, h128, h168, h169, h226⟩ := u8_vals
    by_cases hZero : rem = 0
    · have hGe : input.val.length ≤ idx.val := by omega
      unfold escape_js_string_into_loop at hLoop
      rw [loop] at hLoop
      unfold escape_js_string_into_loop.body at hLoop
      dsimp only at hLoop
      rw [slice_get_none input idx (by omega), bind_ok, bind_ok] at hLoop
      dsimp only at hLoop
      have hFinalEq := ok_vec_u8_inj hLoop
      subst hFinalEq
      exact ⟨acc, hOutEq, hInv.1⟩
    · have hIn : idx.val < input.val.length := by omega
      have hIdxLtMax : idx.val < Usize.max := by have := input.property; omega
      have hAdd1Val : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
        saturating_add_one_val idx hIdxLtMax
      unfold escape_js_string_into_loop at hLoop
      rw [loop] at hLoop
      unfold escape_js_string_into_loop.body at hLoop
      dsimp only at hLoop
      rw [slice_get_some input idx hIn, bind_ok] at hLoop
      dsimp only at hLoop
      generalize hByte : input.val[idx.val]'hIn = byte at hLoop
      split at hLoop
      · obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
        obtain ⟨out1, hP1, hBody1⟩ := rustm_bind_eq_ok hBody
        obtain ⟨out2, hP2, hBody2⟩ := rustm_bind_eq_ok hBody1
        rw [saturating_add_usize_eq_gen, bind_ok] at hBody2
        have hCf := ok_cf_inj hBody2; subst hCf
        have hO1 := (vec_push_succeeds out 92#u8).ofOk out1 hP1
        have hO2 := (vec_push_succeeds out1 92#u8).ofOk out2 hP2
        have hOut2Eq : out2.val = initOut.val ++ (acc ++ [92#u8, 92#u8]) := by
          simp [hO2, hO1, hOutEq, List.append_assoc]
        have hInv' := loop_inv_append_ascii_token input.val idx.val (UScalar.saturating_add idx 1#usize).val
          acc [92#u8, 92#u8] hInv (by decide) (by simp [NoUnescapedQuote, h92])
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h92] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h92] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h92] | p + 2 => simp at hp)
        exact ih (input.val.length - (UScalar.saturating_add idx 1#usize).val) (by omega)
          (UScalar.saturating_add idx 1#usize) out2 finalOut (acc ++ [92#u8, 92#u8]) rfl hOut2Eq hInv' hAfter
      · obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
        obtain ⟨out1, hP1, hBody1⟩ := rustm_bind_eq_ok hBody
        obtain ⟨out2, hP2, hBody2⟩ := rustm_bind_eq_ok hBody1
        rw [saturating_add_usize_eq_gen, bind_ok] at hBody2
        have hCf := ok_cf_inj hBody2; subst hCf
        have hO1 := (vec_push_succeeds out 92#u8).ofOk out1 hP1
        have hO2 := (vec_push_succeeds out1 34#u8).ofOk out2 hP2
        have hOut2Eq : out2.val = initOut.val ++ (acc ++ [92#u8, 34#u8]) := by
          simp [hO2, hO1, hOutEq, List.append_assoc]
        have hInv' := loop_inv_append_ascii_token input.val idx.val (UScalar.saturating_add idx 1#usize).val
          acc [92#u8, 34#u8] hInv (by decide) (by simp [NoUnescapedQuote, h92])
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h34] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h34] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h34] | p + 2 => simp at hp)
        exact ih (input.val.length - (UScalar.saturating_add idx 1#usize).val) (by omega)
          (UScalar.saturating_add idx 1#usize) out2 finalOut (acc ++ [92#u8, 34#u8]) rfl hOut2Eq hInv' hAfter
      · obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
        obtain ⟨out1, hP1, hBody1⟩ := rustm_bind_eq_ok hBody
        obtain ⟨out2, hP2, hBody2⟩ := rustm_bind_eq_ok hBody1
        rw [saturating_add_usize_eq_gen, bind_ok] at hBody2
        have hCf := ok_cf_inj hBody2; subst hCf
        have hO1 := (vec_push_succeeds out 92#u8).ofOk out1 hP1
        have hO2 := (vec_push_succeeds out1 110#u8).ofOk out2 hP2
        have hOut2Eq : out2.val = initOut.val ++ (acc ++ [92#u8, 110#u8]) := by
          simp [hO2, hO1, hOutEq, List.append_assoc]
        have hInv' := loop_inv_append_ascii_token input.val idx.val (UScalar.saturating_add idx 1#usize).val
          acc [92#u8, 110#u8] hInv (by decide) (by simp [NoUnescapedQuote, h92])
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h110] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h110] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h110] | p + 2 => simp at hp)
        exact ih (input.val.length - (UScalar.saturating_add idx 1#usize).val) (by omega)
          (UScalar.saturating_add idx 1#usize) out2 finalOut (acc ++ [92#u8, 110#u8]) rfl hOut2Eq hInv' hAfter
      · obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
        obtain ⟨out1, hP1, hBody1⟩ := rustm_bind_eq_ok hBody
        obtain ⟨out2, hP2, hBody2⟩ := rustm_bind_eq_ok hBody1
        rw [saturating_add_usize_eq_gen, bind_ok] at hBody2
        have hCf := ok_cf_inj hBody2; subst hCf
        have hO1 := (vec_push_succeeds out 92#u8).ofOk out1 hP1
        have hO2 := (vec_push_succeeds out1 114#u8).ofOk out2 hP2
        have hOut2Eq : out2.val = initOut.val ++ (acc ++ [92#u8, 114#u8]) := by
          simp [hO2, hO1, hOutEq, List.append_assoc]
        have hInv' := loop_inv_append_ascii_token input.val idx.val (UScalar.saturating_add idx 1#usize).val
          acc [92#u8, 114#u8] hInv (by decide) (by simp [NoUnescapedQuote, h92])
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h114] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h114] | p + 2 => simp at hp)
          (by intro p hp; match p with | 0 => simp [h92] | 1 => simp [h114] | p + 2 => simp at hp)
        exact ih (input.val.length - (UScalar.saturating_add idx 1#usize).val) (by omega)
          (UScalar.saturating_add idx 1#usize) out2 finalOut (acc ++ [92#u8, 114#u8]) rfl hOut2Eq hInv' hAfter
      · rename_i hIs92 hIs34 hIs10 hIs13
        obtain ⟨bLine, hLineEq, hLineSpec⟩ := is_utf8_line_sep_at_sound input idx hIn
        rw [hLineEq, bind_ok] at hLoop
        cases hLineB : bLine
        · rw [hLineB] at hLoop hLineSpec
          simp only [Bool.false_eq_true, ↓reduceIte] at hLoop
          obtain ⟨bPara, hParaEq, hParaSpec⟩ := is_utf8_para_sep_at_sound input idx hIn
          rw [hParaEq, bind_ok] at hLoop
          cases hParaB : bPara
          · rw [hParaB] at hLoop hParaSpec
            simp only [Bool.false_eq_true, ↓reduceIte] at hLoop
            obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
            obtain ⟨out1, hP1, hBody1⟩ := rustm_bind_eq_ok hBody
            rw [saturating_add_usize_eq_gen, bind_ok] at hBody1
            have hCf := ok_cf_inj hBody1; subst hCf
            have hO1 := (vec_push_succeeds out byte).ofOk out1 hP1
            have hOut1Eq : out1.val = initOut.val ++ (acc ++ [byte]) := by
              simp [hO1, hOutEq, List.append_assoc]
            have hNeVal : ∀ (x : Std.U8), byte ≠ x → byte.val ≠ x.val :=
              fun x hNe hV => hNe (UScalar.eq_of_val_eq hV)
            have hInv' := loop_inv_append_passthrough input.val idx.val hIn acc byte hByte.symm hInv
              (by have := hNeVal 92#u8 hIs92; omega)
              (by have := hNeVal 34#u8 hIs34; omega)
              (by have := hNeVal 10#u8 hIs10; omega)
              (by have := hNeVal 13#u8 hIs13; omega)
              (by intro h; exact Bool.false_ne_true (hLineSpec.mpr h))
              (by intro h; exact Bool.false_ne_true (hParaSpec.mpr h))
            rw [← hAdd1Val] at hInv'
            exact ih (input.val.length - (UScalar.saturating_add idx 1#usize).val) (by omega)
              (UScalar.saturating_add idx 1#usize) out1 finalOut (acc ++ [byte]) rfl hOut1Eq hInv' hAfter
          · rw [hParaB] at hLoop hParaSpec
            simp only [↓reduceIte] at hLoop
            have hParaTrue := hParaSpec.mp rfl
            have hIn2 : idx.val + 2 < input.val.length := by
              by_contra hGe
              have hN := List.getElem?_eq_none (by omega : input.val.length ≤ idx.val + 2)
              rw [hN] at hParaTrue
              cases hParaTrue.2.2
            have h3Val : (3#usize : Std.Usize).val = 3 := by decide
            have hAdd3Val : (UScalar.saturating_add idx 3#usize).val = idx.val + 3 := by
              have := input.property
              have hS := saturating_add_usize_val idx 3#usize (by omega)
              omega
            obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
            obtain ⟨out1, hP1, hB1⟩ := rustm_bind_eq_ok hBody
            obtain ⟨out2, hP2, hB2⟩ := rustm_bind_eq_ok hB1
            obtain ⟨out3, hP3, hB3⟩ := rustm_bind_eq_ok hB2
            obtain ⟨out4, hP4, hB4⟩ := rustm_bind_eq_ok hB3
            obtain ⟨out5, hP5, hB5⟩ := rustm_bind_eq_ok hB4
            obtain ⟨out6, hP6, hB6⟩ := rustm_bind_eq_ok hB5
            rw [saturating_add_usize_eq_gen, bind_ok] at hB6
            have hCf := ok_cf_inj hB6; subst hCf
            have hO1 := (vec_push_succeeds out 92#u8).ofOk out1 hP1
            have hO2 := (vec_push_succeeds out1 117#u8).ofOk out2 hP2
            have hO3 := (vec_push_succeeds out2 50#u8).ofOk out3 hP3
            have hO4 := (vec_push_succeeds out3 48#u8).ofOk out4 hP4
            have hO5 := (vec_push_succeeds out4 50#u8).ofOk out5 hP5
            have hO6 := (vec_push_succeeds out5 57#u8).ofOk out6 hP6
            set tok := [92#u8, 117#u8, 50#u8, 48#u8, 50#u8, 57#u8]
            have hOut6Eq : out6.val = initOut.val ++ (acc ++ tok) := by
              simp [tok, hO6, hO5, hO4, hO3, hO2, hO1, hOutEq, List.append_assoc]
            have hInv' := loop_inv_append_ascii_token input.val idx.val (UScalar.saturating_add idx 3#usize).val
              acc tok hInv (by decide)
              (by simp [tok, NoUnescapedQuote, h92, h50, h48, h57])
              (by intro p hp; match p with
                | 0 => simp [tok, h92] | 1 => simp [tok, h117] | 2 => simp [tok, h50]
                | 3 => simp [tok, h48] | 4 => simp [tok, h50] | 5 => simp [tok, h57]
                | p + 6 => simp [tok] at hp)
              (by intro p hp; match p with
                | 0 => simp [tok, h92] | 1 => simp [tok, h117] | 2 => simp [tok, h50]
                | 3 => simp [tok, h48] | 4 => simp [tok, h50] | 5 => simp [tok, h57]
                | p + 6 => simp [tok] at hp)
              (by intro p hp; match p with
                | 0 => simp [tok, h92] | 1 => simp [tok, h117] | 2 => simp [tok, h50]
                | 3 => simp [tok, h48] | 4 => simp [tok, h50] | 5 => simp [tok, h57]
                | p + 6 => simp [tok] at hp)
            exact ih (input.val.length - (UScalar.saturating_add idx 3#usize).val) (by omega)
              (UScalar.saturating_add idx 3#usize) out6 finalOut (acc ++ tok) rfl hOut6Eq hInv' hAfter
        · rw [hLineB] at hLoop hLineSpec
          simp only [↓reduceIte] at hLoop
          have hLineTrue := hLineSpec.mp rfl
          have hIn2 : idx.val + 2 < input.val.length := by
            by_contra hGe
            have hN := List.getElem?_eq_none (by omega : input.val.length ≤ idx.val + 2)
            rw [hN] at hLineTrue
            cases hLineTrue.2.2
          have h3Val : (3#usize : Std.Usize).val = 3 := by decide
          have hAdd3Val : (UScalar.saturating_add idx 3#usize).val = idx.val + 3 := by
            have := input.property
            have hS := saturating_add_usize_val idx 3#usize (by omega)
            omega
          obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
          obtain ⟨out1, hP1, hB1⟩ := rustm_bind_eq_ok hBody
          obtain ⟨out2, hP2, hB2⟩ := rustm_bind_eq_ok hB1
          obtain ⟨out3, hP3, hB3⟩ := rustm_bind_eq_ok hB2
          obtain ⟨out4, hP4, hB4⟩ := rustm_bind_eq_ok hB3
          obtain ⟨out5, hP5, hB5⟩ := rustm_bind_eq_ok hB4
          obtain ⟨out6, hP6, hB6⟩ := rustm_bind_eq_ok hB5
          rw [saturating_add_usize_eq_gen, bind_ok] at hB6
          have hCf := ok_cf_inj hB6; subst hCf
          have hO1 := (vec_push_succeeds out 92#u8).ofOk out1 hP1
          have hO2 := (vec_push_succeeds out1 117#u8).ofOk out2 hP2
          have hO3 := (vec_push_succeeds out2 50#u8).ofOk out3 hP3
          have hO4 := (vec_push_succeeds out3 48#u8).ofOk out4 hP4
          have hO5 := (vec_push_succeeds out4 50#u8).ofOk out5 hP5
          have hO6 := (vec_push_succeeds out5 56#u8).ofOk out6 hP6
          set tok := [92#u8, 117#u8, 50#u8, 48#u8, 50#u8, 56#u8]
          have hOut6Eq : out6.val = initOut.val ++ (acc ++ tok) := by
            simp [tok, hO6, hO5, hO4, hO3, hO2, hO1, hOutEq, List.append_assoc]
          have hInv' := loop_inv_append_ascii_token input.val idx.val (UScalar.saturating_add idx 3#usize).val
            acc tok hInv (by decide)
            (by simp [tok, NoUnescapedQuote, h92, h50, h48, h56])
            (by intro p hp; match p with
              | 0 => simp [tok, h92] | 1 => simp [tok, h117] | 2 => simp [tok, h50]
              | 3 => simp [tok, h48] | 4 => simp [tok, h50] | 5 => simp [tok, h56]
              | p + 6 => simp [tok] at hp)
            (by intro p hp; match p with
              | 0 => simp [tok, h92] | 1 => simp [tok, h117] | 2 => simp [tok, h50]
              | 3 => simp [tok, h48] | 4 => simp [tok, h50] | 5 => simp [tok, h56]
              | p + 6 => simp [tok] at hp)
            (by intro p hp; match p with
              | 0 => simp [tok, h92] | 1 => simp [tok, h117] | 2 => simp [tok, h50]
              | 3 => simp [tok, h48] | 4 => simp [tok, h50] | 5 => simp [tok, h56]
              | p + 6 => simp [tok] at hp)
          exact ih (input.val.length - (UScalar.saturating_add idx 3#usize).val) (by omega)
            (UScalar.saturating_add idx 3#usize) out6 finalOut (acc ++ tok) rfl hOut6Eq hInv' hAfter

/-- **JS String Escaping Safety Theorem (Buffer-Appending Form)**: Hax-extracted
    `js_escape.escape_js_string_into` appends a byte sequence to `initOut` that
    contains no unescaped `"` (and no dangling trailing `\`), no raw `\n`, no
    raw `\r`, and no raw UTF-8 U+2028 / U+2029 byte sequences. -/
theorem escape_js_string_into_safe (input : Slice Std.U8)
    (initOut finalOut : alloc.vec.Vec Std.U8)
    (hRun : escape_js_string_into input initOut = ok finalOut) :
    ∃ appended : List Std.U8,
      finalOut.val = initOut.val ++ appended ∧ JsStringBodySafe appended := by
  have hInitInv : LoopInv input.val (0#usize : Std.Usize).val [] := by
    refine ⟨⟨by simp [NoUnescapedQuote], ?_, ?_, ?_⟩, ?_, ?_⟩
    · intro p hp; simp at hp
    · intro p hp; simp at hp
    · intro p hp; simp at hp
    · intro h2; simp at h2
    · intro h1; simp at h1
  exact escape_js_string_into_loop_safe input initOut input.val.length 0#usize initOut finalOut []
    (by simp) (by simp) hInitInv hRun

/-- **JS String Escaping Safety Theorem**: Hax-extracted
    `js_escape.escape_js_string_bytes` produces a byte vector containing no
    unescaped `"` (and no dangling trailing `\`), no raw `\n`, no raw `\r`, and
    no raw UTF-8 U+2028 / U+2029 byte sequences. -/
theorem escape_js_string_safe (input : Slice Std.U8)
    (finalOut : alloc.vec.Vec Std.U8)
    (hRun : escape_js_string_bytes input = ok finalOut) :
    JsStringBodySafe finalOut.val := by
  unfold escape_js_string_bytes at hRun
  rw [vec_new_eq, bind_ok] at hRun
  obtain ⟨appended, hEq, hSafe⟩ :=
    escape_js_string_into_safe input (emptyVec Std.U8) finalOut hRun
  simpa [emptyVec_val, hEq] using hSafe

end BuriKernel.Verification.JsEscape
