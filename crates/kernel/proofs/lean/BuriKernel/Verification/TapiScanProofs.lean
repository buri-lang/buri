import BuriKernel.Verification.TapiScanSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's TAPI/libSystem Scanner Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.tapi_scan.*`), called directly by
`cli/src/build/libsystem.rs`:

1. `is_safe_tbd_single_quoted_symbol_sound`: returns `ok true` iff `bytes` is
   non-empty and contains no `'`, `\r`, `\n`, or `\0` byte.
2. `step_bracket_depth_no_underflow`: always succeeds, increments saturating on
   `'['`, decrements saturating at `0` (never underflowing) on `']'`, and is
   identity on all other bytes.
3. `checked_ar_member_span_in_bounds`: whenever `checked_ar_member_span`
   returns `Some (spanEnd, nextPos)`, `pos ≤ spanEnd ≤ file_len`,
   `spanEnd = pos + size`, `nextPos = spanEnd + size % 2`, and
   `(nextPos - pos) % 2 = 0`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.tapi_scan
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.TapiScan

/-! ## Helper Lemmas -/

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

private theorem is_safe_tbd_loop_total_and_sound (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (safe : Bool),
      bytes.val.length - idx.val = remaining →
      ∃ res : Bool,
        is_safe_tbd_single_quoted_symbol_loop idx bytes safe = ok res ∧
        (res = true ↔
          safe = true ∧
          ∀ pos (hIn : pos < bytes.val.length), idx.val ≤ pos →
            ¬ IsForbiddenTbdByte (bytes.val[pos]'hIn)) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx safe hRem
    unfold is_safe_tbd_single_quoted_symbol_loop
    rw [loop]
    unfold is_safe_tbd_single_quoted_symbol_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      refine ⟨safe, rfl, ?_⟩
      constructor
      · intro hS; exact ⟨hS, fun pos hIn hGe => by omega⟩
      · rintro ⟨hS, _⟩; exact hS
  | succ prevRem ih =>
    intro idx safe hRem
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := bytes.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    unfold is_safe_tbd_single_quoted_symbol_loop
    rw [loop]
    unfold is_safe_tbd_single_quoted_symbol_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hInB, hGetB⟩ | ⟨hOutB, _⟩
    · rw [hGetB, bind_ok]
      dsimp only
      rw [saturating_add_usize_eq, bind_ok]
      simp only [bind_ok]
      set b := bytes.val[idx.val]'hInB
      set stepOk : Bool :=
        !((((decide (b = 39#u8) || decide (b = 13#u8)) || decide (b = 10#u8)) || decide (b = 0#u8)))
      have hStepIff : stepOk = true ↔ ¬ IsForbiddenTbdByte b := by
        simp only [stepOk, Bool.not_eq_true', Bool.or_eq_false_iff, decide_eq_false_iff_not,
          IsForbiddenTbdByte]
        have hEqVal : ∀ (x y : Std.U8), (x = y) ↔ (x.val = y.val) := by
          intro x y
          constructor
          · intro h; rw [h]
          · intro h; cases x; cases y; simp [UScalar.val] at h; congr; exact BitVec.eq_of_toNat_eq h
        have h39 : (39#u8 : Std.U8).val = 39 := by decide
        have h13 : (13#u8 : Std.U8).val = 13 := by decide
        have h10 : (10#u8 : Std.U8).val = 10 := by decide
        have h0 : (0#u8 : Std.U8).val = 0 := by decide
        rw [hEqVal b 39#u8, hEqVal b 13#u8, hEqVal b 10#u8, hEqVal b 0#u8, h39, h13, h10, h0]
        tauto
      obtain ⟨res, hResEq, hResSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) (safe && stepOk) (by omega)
      refine ⟨res, hResEq, ?_⟩
      rw [hResSpec]
      constructor
      · rintro ⟨hAndTrue, hAfter⟩
        rw [Bool.and_eq_true] at hAndTrue
        rcases hAndTrue with ⟨hSafeT, hStepT⟩
        refine ⟨hSafeT, ?_⟩
        intro pos hPos hGe
        by_cases hEq : pos = idx.val
        · subst hEq; exact hStepIff.mp hStepT
        · exact hAfter pos hPos (by omega)
      · rintro ⟨hSafeT, hAll⟩
        have hCur := hAll idx.val hInB (Nat.le_refl _)
        have hStepT : stepOk = true := hStepIff.mpr hCur
        refine ⟨by simp [hSafeT, hStepT], ?_⟩
        intro pos hPos hGe
        exact hAll pos hPos (by omega)
    · omega

/-! ## Headline Theorems -/

/-- **Headline TAPI-Scan Theorem 1**: `tapi_scan.is_safe_tbd_single_quoted_symbol`
    returns `ok true` iff `bytes` is non-empty and contains no `'`, `\r`, `\n`,
    or `\0` byte. -/
theorem is_safe_tbd_single_quoted_symbol_sound (bytes : Slice Std.U8) :
    buri_kernel.tapi_scan.is_safe_tbd_single_quoted_symbol bytes = ok true ↔
      SafeTbdSingleQuotedSymbol bytes := by
  unfold buri_kernel.tapi_scan.is_safe_tbd_single_quoted_symbol
  have hEmpty : core.slice.Slice.is_empty bytes = ok (decide (bytes.val.length = 0)) := by
    simp only [core.slice.Slice.is_empty, core.slice.Slice.len,
      rust_primitives.slice.slice_length, bind_ok]
    have hIff : (Slice.len bytes = 0#usize) ↔ (bytes.val.length = 0) := by
      constructor
      · intro h; simpa [Slice.len] using congrArg UScalar.val h
      · intro h; exact UScalar.eq_of_val_eq (by simpa [Slice.len] using h)
    by_cases h : bytes.val.length = 0
    · simp [h, hIff.mpr h]
    · have hNe : Slice.len bytes ≠ 0#usize := fun he => h (hIff.mp he)
      simp [h, hNe]
  rw [hEmpty, bind_ok]
  have hNotEq : (decide (¬ decide (bytes.val.length = 0) = true)) = !decide (bytes.val.length = 0) := by
    cases decide (bytes.val.length = 0) <;> rfl
  obtain ⟨res, hResEq, hResSpec⟩ :=
    is_safe_tbd_loop_total_and_sound bytes bytes.val.length 0#usize
      (!decide (bytes.val.length = 0)) (by simp)
  rw [hNotEq, hResEq]
  constructor
  · intro hOk
    have hResTrue : res = true := by
      have hOpt := congrArg Option.ofRustM hOk
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    obtain ⟨hNonEmpty, hAll⟩ := hResSpec.mp hResTrue
    have hPos : 0 < bytes.val.length := by
      simp only [Bool.not_eq_true', decide_eq_false_iff_not] at hNonEmpty
      omega
    exact ⟨hPos, fun i hi => hAll i hi (Nat.zero_le _)⟩
  · rintro ⟨hPos, hAll⟩
    have hNonEmpty : (!decide (bytes.val.length = 0)) = true := by
      simp only [Bool.not_eq_true', decide_eq_false_iff_not]
      omega
    have hResTrue : res = true := hResSpec.mpr ⟨hNonEmpty, fun i hi _ => hAll i hi⟩
    rw [hResTrue]

/-- **Headline TAPI-Scan Theorem 2**: `tapi_scan.step_bracket_depth` always
    succeeds without underflow or overflow: `'['` saturating-increments, `']'`
    saturating-decrements (staying `0` at `0`), and all other bytes leave
    `depth` unchanged. -/
theorem step_bracket_depth_no_underflow (depth : Std.Usize) (byte : Std.U8) :
    ∃ next : Std.Usize,
      buri_kernel.tapi_scan.step_bracket_depth depth byte = ok next ∧
      (byte.val = 91 → next.val = min (depth.val + 1) Usize.max) ∧
      (byte.val = 93 → next.val = depth.val - 1 ∧ (depth.val = 0 → next.val = 0)) ∧
      (byte.val ≠ 91 → byte.val ≠ 93 → next = depth) := by
  unfold buri_kernel.tapi_scan.step_bracket_depth
  have hOne : (1#usize : Std.Usize).val = 1 := by decide
  have hBound := depth.hBounds
  have hMaxEq : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
    simp [Usize.max, Usize.numBits]
  have hPowPos : 0 < 2 ^ UScalarTy.Usize.numBits := Nat.two_pow_pos _
  by_cases hOpen : byte = 91#u8
  · subst hOpen
    refine ⟨UScalar.saturating_add depth 1#usize, rfl, ?_, ?_, ?_⟩
    · intro _
      unfold UScalar.saturating_add
      change (BitVec.ofNat UScalarTy.Usize.numBits (min (UScalar.max .Usize) (depth.val + (1#usize).val))).toNat =
        min (depth.val + 1) Usize.max
      have hUMax : UScalar.max .Usize = Usize.max := by simp [UScalar.max, Usize.max, Usize.numBits]
      rw [hUMax, BitVec.toNat_ofNat, hOne, Nat.mod_eq_of_lt (by omega)]
      omega
    · intro h; exact absurd h (by decide)
    · intro h _; exact absurd rfl h
  · by_cases hClose : byte = 93#u8
    · subst hClose
      refine ⟨UScalar.saturating_sub depth 1#usize, rfl, ?_, ?_, ?_⟩
      · intro h; exact absurd h (by decide)
      · intro _
        have hSub : (UScalar.saturating_sub depth 1#usize).val = depth.val - 1 := by
          unfold UScalar.saturating_sub
          change (BitVec.ofNat UScalarTy.Usize.numBits (depth.val - (1#usize).val)).toNat = depth.val - 1
          rw [BitVec.toNat_ofNat, hOne, Nat.mod_eq_of_lt (by omega)]
        exact ⟨hSub, fun h0 => by omega⟩
      · intro _ h; exact absurd rfl h
    · have hNe91 : byte.val ≠ 91 := by
        intro h
        apply hOpen
        exact UScalar.eq_of_val_eq (by simpa using h)
      have hNe93 : byte.val ≠ 93 := by
        intro h
        apply hClose
        exact UScalar.eq_of_val_eq (by simpa using h)
      refine ⟨depth, ?_, fun h => absurd h hNe91, fun h => absurd h hNe93, fun _ _ => rfl⟩
      split
      · contradiction
      · contradiction
      · rfl

private theorem usize_checked_add_cases (a b : Std.Usize) :
    (∃ sum : Std.Usize, sum.val = a.val + b.val ∧
      core.num.Usize.checked_add a b = ok (core.option.Option.Some sum)) ∨
    core.num.Usize.checked_add a b = ok core.option.Option.None := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize, bind_ok]
  by_cases hOv : a.val + b.val ≥ 2 ^ UScalarTy.Usize.numBits
  · right
    have hOvTrue : (UScalar.overflowing_add a b).2 = true := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_true_eq]
      exact hOv
    cases hPair : UScalar.overflowing_add a b with
    | mk sum ov =>
      rw [hPair] at hOvTrue
      subst hOvTrue
      rfl
  · left
    have hOvFalse : (UScalar.overflowing_add a b).2 = false := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_false_iff_not]
      exact hOv
    cases hPair : UScalar.overflowing_add a b with
    | mk sum ov =>
      rw [hPair] at hOvFalse
      subst hOvFalse
      refine ⟨sum, ?_, rfl⟩
      have hSumBv : sum.bv = a.bv + b.bv := by
        have hFst : (UScalar.overflowing_add a b).1 = sum := by rw [hPair]
        rw [← hFst]; rfl
      have hA : a.bv.toNat = a.val := rfl
      have hB : b.bv.toNat = b.val := rfl
      change sum.bv.toNat = a.bv.toNat + b.bv.toNat
      rw [hSumBv, BitVec.toNat_add, Nat.mod_eq_of_lt (by omega)]

/-- **Headline TAPI-Scan Theorem 3**: `tapi_scan.checked_ar_member_span`
    guarantees `pos ≤ spanEnd ≤ file_len`, `spanEnd = pos + size`,
    `nextPos = spanEnd + size % 2`, and 2-byte even alignment progress
    `(nextPos - pos) % 2 = 0`. -/
theorem checked_ar_member_span_in_bounds (pos size file_len spanEnd nextPos : Std.Usize)
    (hOk : buri_kernel.tapi_scan.checked_ar_member_span pos size file_len =
      ok (core.option.Option.Some (spanEnd, nextPos))) :
    ArMemberSpanValid pos size file_len spanEnd nextPos := by
  unfold buri_kernel.tapi_scan.checked_ar_member_span at hOk
  rcases usize_checked_add_cases pos size with ⟨endVal, hEndEq, hAdd1⟩ | hAdd1None
  · rw [hAdd1, bind_ok] at hOk
    dsimp only at hOk
    split at hOk
    · rename_i hLe
      have hLeVal : endVal.val ≤ file_len.val := hLe
      simp only [lift, bind_ok] at hOk
      rcases usize_checked_add_cases endVal (size &&& 1#usize) with
        ⟨nextVal, hNextEq, hAdd2⟩ | hAdd2None
      · rw [hAdd2, bind_ok] at hOk
        simp only [ok.injEq] at hOk
        injection hOk with hPair
        injection hPair with hEndId hNextId
        subst hEndId; subst hNextId
        have hAnd1 : (size &&& 1#usize).val = size.val % 2 := by
          simp only [UScalar.val, UScalar.bv_and]
          rw [BitVec.toNat_and]
          have h1 : (1#usize : Std.Usize).bv.toNat = 2 ^ 1 - 1 := by decide
          rw [h1]
          exact Nat.and_two_pow_sub_one_eq_mod size.bv.toNat 1
        unfold ArMemberSpanValid
        refine ⟨hEndEq, by omega, hLeVal, by omega, by omega, by omega⟩
      · rw [hAdd2None, bind_ok] at hOk
        simp at hOk
    · simp at hOk
  · rw [hAdd1None, bind_ok] at hOk
    simp at hOk

end BuriKernel.Verification.TapiScan
