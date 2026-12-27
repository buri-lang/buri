import BuriKernel.Verification.PureHttpSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Runtime HTTP Framing & Header Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.pure_http.*`), which is shared directly with
`cli/runtime/{net,http}.rs` via `cli/runtime/pure_http.rs`:

1. `is_safe_header_bytes_sound`: returns `ok true` iff no byte is `\r` (13),
   `\n` (10), or `\0` (0).
2. `is_forbidden_response_header_case_insensitive`: matches `content-length`,
   `connection`, and `transfer-encoding` regardless of ASCII case.
3. `combine_http_content_length_sound`: conflicting duplicate `Content-Length`
   values are always rejected (`ok none`), while first/matching values succeed.
4. `validate_framing_exclusivity_sound`: never allows both `Content-Length` and
   `Transfer-Encoding`.
5. `verify_chunk_crlf_sound`: returns `ok true` iff `pos + 1 < data.length` and
   `data[pos] = 13 ∧ data[pos + 1] = 10`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.pure_http
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.PureHttp

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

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

private theorem slice_get_u8_cases (slice : Slice Std.U8) (idx : Std.Usize) :
    (∃ (hIn : idx.val < slice.val.length),
      slice_get_u8 slice idx = ok (core.option.Option.Some (slice.val[idx.val]'hIn))) ∨
    (slice.val.length ≤ idx.val ∧
      slice_get_u8 slice idx = ok core.option.Option.None) := by
  unfold slice_get_u8
  rcases slice_get_cases slice idx with ⟨hIn, hGet⟩ | ⟨hOut, hGet⟩
  · left
    refine ⟨hIn, ?_⟩
    rw [hGet, bind_ok]
  · right
    refine ⟨hOut, ?_⟩
    rw [hGet, bind_ok]

private theorem usize_checked_add_one_cases (pos : Std.Usize) :
    (pos.val + 1 ≤ Usize.max ∧
      ∃ next : Std.Usize, next.val = pos.val + 1 ∧
        core.num.Usize.checked_add pos 1#usize = ok (core.option.Option.Some next)) ∨
    (Usize.max < pos.val + 1 ∧
      core.num.Usize.checked_add pos 1#usize = ok core.option.Option.None) := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize, bind_ok]
  have hOne : (1#usize : Std.Usize).val = 1 := by decide
  have hMax : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
    simp [Usize.max, Usize.numBits]
  have hPos : 0 < 2 ^ UScalarTy.Usize.numBits := Nat.two_pow_pos _
  by_cases hOv : pos.val + 1 ≥ 2 ^ UScalarTy.Usize.numBits
  · right
    have hOvTrue : (UScalar.overflowing_add pos 1#usize).2 = true := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_true_eq]
      change pos.val + (1#usize : Std.Usize).val ≥ 2 ^ UScalarTy.Usize.numBits
      rw [hOne]; exact hOv
    refine ⟨by omega, ?_⟩
    cases hPair : UScalar.overflowing_add pos 1#usize with
    | mk sum ov =>
      rw [hPair] at hOvTrue
      subst hOvTrue
      rfl
  · left
    have hOvFalse : (UScalar.overflowing_add pos 1#usize).2 = false := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_false_iff_not]
      change ¬ (pos.val + (1#usize : Std.Usize).val ≥ 2 ^ UScalarTy.Usize.numBits)
      rw [hOne]; exact hOv
    refine ⟨by omega, (UScalar.overflowing_add pos 1#usize).1, ?_, ?_⟩
    · have hAddMod :
          (UScalar.overflowing_add pos 1#usize).1.val =
            (pos.val + (1#usize : Std.Usize).val) % 2 ^ UScalarTy.Usize.numBits := by
        unfold UScalar.overflowing_add
        exact BitVec.toNat_add pos.bv (1#usize : Std.Usize).bv
      rw [hAddMod, hOne]
      exact Nat.mod_eq_of_lt (by omega)
    · cases hPair : UScalar.overflowing_add pos 1#usize with
      | mk sum ov =>
        rw [hPair] at hOvFalse
        subst hOvFalse
        rfl

private theorem ascii_to_lower_spec (byte : Std.U8) :
    ∃ out : Std.U8, ascii_to_lower byte = ok out ∧ out.val = asciiLowerNat byte.val := by
  have h65 : (65#u8 : Std.U8).val = 65 := by decide
  have h90 : (90#u8 : Std.U8).val = 90 := by decide
  have h32 : (32#u8 : Std.U8).val = 32 := by decide
  unfold ascii_to_lower asciiLowerNat
  by_cases hUpper : 65 ≤ byte.val ∧ byte.val ≤ 90
  · have hCond : ((byte >= 65#u8) && (byte <= 90#u8)) = true := by
      simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le, UScalar.le_equiv, h65, h90]
      exact hUpper
    rw [hCond]
    simp only [↓reduceIte, core.num.U8.wrapping_add, rust_primitives.arithmetic.wrapping_add_u8]
    refine ⟨UScalar.wrapping_add byte 32#u8, rfl, ?_⟩
    have hVal : (UScalar.wrapping_add byte 32#u8).val = (byte.val + (32#u8 : Std.U8).val) % 256 := by
      unfold UScalar.wrapping_add
      exact BitVec.toNat_add byte.bv (32#u8 : Std.U8).bv
    rw [hVal, h32]
    have hLt : byte.val + 32 < 256 := by omega
    simp only [hUpper]
    exact Nat.mod_eq_of_lt hLt
  · have hCond : ((byte >= 65#u8) && (byte <= 90#u8)) = false := by
      simp only [Bool.and_eq_false_iff, decide_eq_false_iff_not, ge_iff_le, UScalar.le_equiv, h65, h90]
      by_cases h1 : 65 ≤ byte.val
      · exact Or.inr (fun h2 => hUpper ⟨h1, h2⟩)
      · exact Or.inl h1
    rw [hCond]
    simp only [Bool.false_eq_true, ↓reduceIte, hUpper]
    exact ⟨byte, rfl, rfl⟩

private theorem is_safe_header_byte_sound (byte : Std.U8) :
    is_safe_header_byte byte = ok true ↔ IsSafeHeaderByteSpec byte.val := by
  have h13 : (13#u8 : Std.U8).val = 13 := by decide
  have h10 : (10#u8 : Std.U8).val = 10 := by decide
  have h0 : (0#u8 : Std.U8).val = 0 := by decide
  unfold is_safe_header_byte IsSafeHeaderByteSpec
  constructor
  · intro hOk
    have hTrue := ok_bool_inj hOk
    simp only [Bool.and_eq_true, bne_iff_ne, ne_eq] at hTrue
    rcases hTrue with ⟨⟨hNe13, hNe10⟩, hNe0⟩
    refine ⟨?_, ?_, ?_⟩
    · intro hEq; apply hNe13; exact UScalar.eq_of_val_eq (by omega)
    · intro hEq; apply hNe10; exact UScalar.eq_of_val_eq (by omega)
    · intro hEq; apply hNe0; exact UScalar.eq_of_val_eq (by omega)
  · rintro ⟨hNe13, hNe10, hNe0⟩
    apply congrArg ok
    simp only [Bool.and_eq_true, bne_iff_ne, ne_eq]
    refine ⟨⟨?_, ?_⟩, ?_⟩
    · intro hEq; apply hNe13; rw [hEq, h13]
    · intro hEq; apply hNe10; rw [hEq, h10]
    · intro hEq; apply hNe0; rw [hEq, h0]

private theorem is_safe_header_bytes_loop_sound (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (accOk : Bool),
      bytes.val.length - idx.val = remaining →
      (is_safe_header_bytes_loop idx bytes accOk = ok true ↔
        accOk = true ∧
        ∀ pos (hIn : pos < bytes.val.length), idx.val ≤ pos →
          IsSafeHeaderByteSpec (bytes.val[pos]'hIn).val) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx accOk hRem
    unfold is_safe_header_bytes_loop
    rw [loop]
    unfold is_safe_header_bytes_loop.body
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
    unfold is_safe_header_bytes_loop
    rw [loop]
    unfold is_safe_header_bytes_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hInB, hGetB⟩ | ⟨hOutB, _⟩
    · rw [hGetB, bind_ok]
      dsimp only
      set byte := bytes.val[idx.val]'hInB
      have hByteTotal : ∃ isSafe : Bool, is_safe_header_byte byte = ok isSafe := ⟨_, rfl⟩
      obtain ⟨isSafe, hSafeEq⟩ := hByteTotal
      rw [hSafeEq, bind_ok, saturating_add_usize_eq, bind_ok]
      simp only [bind_ok]
      have hTail := ih (UScalar.saturating_add idx 1#usize) (accOk && isSafe) (by omega)
      constructor
      · intro hRest
        have ⟨hAnd, hAfter⟩ := hTail.mp hRest
        rw [Bool.and_eq_true] at hAnd
        rcases hAnd with ⟨hAcc, hSafeTrue⟩
        rw [hSafeTrue] at hSafeEq
        have hHere := (is_safe_header_byte_sound byte).mp hSafeEq
        refine ⟨hAcc, fun pos hPosIn hGe => ?_⟩
        by_cases hEq : pos = idx.val
        · subst hEq; exact hHere
        · exact hAfter pos hPosIn (by omega)
      · rintro ⟨hAcc, hAll⟩
        have hHereTrue := (is_safe_header_byte_sound byte).mpr (hAll idx.val hInB (Nat.le_refl _))
        rw [hSafeEq] at hHereTrue
        have hSafeTrue : isSafe = true := ok_bool_inj hHereTrue
        apply hTail.mpr
        refine ⟨by simp [hAcc, hSafeTrue], fun pos hPosIn hGe => hAll pos hPosIn (by omega)⟩
    · omega

/-- **Header-Safety Soundness Theorem**: `pure_http::is_safe_header_bytes` returns
    `ok true` if and only if no byte in `bytes` is `\r` (13), `\n` (10), or `\0` (0). -/
theorem is_safe_header_bytes_sound (bytes : Slice Std.U8) :
    is_safe_header_bytes bytes = ok true ↔ IsSafeHeaderBytesSpec bytes.val := by
  unfold is_safe_header_bytes IsSafeHeaderBytesSpec
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  have hLoop := is_safe_header_bytes_loop_sound bytes bytes.val.length 0#usize true (by omega)
  constructor
  · intro hOk
    have ⟨_, hAll⟩ := hLoop.mp hOk
    intro idx hIn
    exact hAll idx hIn (by omega)
  · intro hSpec
    apply hLoop.mpr
    exact ⟨rfl, fun pos hPosIn _ => hSpec pos hPosIn⟩

private theorem eq_ignore_ascii_case_bytes_loop_total
    (left right : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (accOk : Bool),
      left.val.length - idx.val = remaining →
      ∃ out : Bool, eq_ignore_ascii_case_bytes_loop idx left right accOk = ok out := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx accOk hRem
    unfold eq_ignore_ascii_case_bytes_loop
    rw [loop]
    unfold eq_ignore_ascii_case_bytes_loop.body
    dsimp only
    rcases slice_get_cases left idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      exact ⟨accOk, rfl⟩
  | succ prevRem ih =>
    intro idx accOk hRem
    have hIn : idx.val < left.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := left.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    unfold eq_ignore_ascii_case_bytes_loop
    rw [loop]
    unfold eq_ignore_ascii_case_bytes_loop.body
    dsimp only
    rcases slice_get_cases left idx with ⟨hInL, hGetL⟩ | ⟨hOutL, _⟩
    · rw [hGetL, bind_ok]
      dsimp only
      rcases slice_get_u8_cases right idx with ⟨hInR, hGetR⟩ | ⟨_, hGetR⟩
      · rw [hGetR, bind_ok]
        dsimp only
        obtain ⟨lLow, hLLow, _⟩ := ascii_to_lower_spec (left.val[idx.val]'hInL)
        obtain ⟨rLow, hRLow, _⟩ := ascii_to_lower_spec (right.val[idx.val]'hInR)
        rw [hLLow, bind_ok, hRLow, bind_ok, bind_ok, saturating_add_usize_eq, bind_ok]
        simp only [bind_ok]
        exact ih (UScalar.saturating_add idx 1#usize) (accOk && decide (lLow = rLow)) (by omega)
      · rw [hGetR, bind_ok]
        dsimp only
        rw [bind_ok, saturating_add_usize_eq, bind_ok]
        simp only [bind_ok]
        exact ih (UScalar.saturating_add idx 1#usize) false (by omega)
    · omega

private theorem eq_ignore_ascii_case_bytes_loop_sound
    (left right : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (accOk : Bool),
      left.val.length - idx.val = remaining →
      (eq_ignore_ascii_case_bytes_loop idx left right accOk = ok true ↔
        accOk = true ∧
        ∀ pos (hL : pos < left.val.length), idx.val ≤ pos →
          ∃ hR : pos < right.val.length,
            asciiLowerNat (left.val[pos]'hL).val = asciiLowerNat (right.val[pos]'hR).val) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx accOk hRem
    unfold eq_ignore_ascii_case_bytes_loop
    rw [loop]
    unfold eq_ignore_ascii_case_bytes_loop.body
    dsimp only
    rcases slice_get_cases left idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      constructor
      · intro hOk
        exact ⟨ok_bool_inj hOk, fun pos hL hGe => by omega⟩
      · rintro ⟨hAcc, _⟩
        subst hAcc
        rfl
  | succ prevRem ih =>
    intro idx accOk hRem
    have hIn : idx.val < left.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := left.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    unfold eq_ignore_ascii_case_bytes_loop
    rw [loop]
    unfold eq_ignore_ascii_case_bytes_loop.body
    dsimp only
    rcases slice_get_cases left idx with ⟨hInL, hGetL⟩ | ⟨hOutL, _⟩
    · rw [hGetL, bind_ok]
      dsimp only
      rcases slice_get_u8_cases right idx with ⟨hInR, hGetR⟩ | ⟨hOutR, hGetR⟩
      · rw [hGetR, bind_ok]
        dsimp only
        obtain ⟨lLow, hLLow, hLLowVal⟩ := ascii_to_lower_spec (left.val[idx.val]'hInL)
        obtain ⟨rLow, hRLow, hRLowVal⟩ := ascii_to_lower_spec (right.val[idx.val]'hInR)
        rw [hLLow, bind_ok, hRLow, bind_ok, bind_ok, saturating_add_usize_eq, bind_ok]
        simp only [bind_ok]
        have hTail := ih (UScalar.saturating_add idx 1#usize) (accOk && decide (lLow = rLow)) (by omega)
        constructor
        · intro hRest
          have ⟨hAnd, hAfter⟩ := hTail.mp hRest
          rw [Bool.and_eq_true, decide_eq_true_eq] at hAnd
          rcases hAnd with ⟨hAcc, hLowEq⟩
          refine ⟨hAcc, fun pos hL hGe => ?_⟩
          by_cases hEq : pos = idx.val
          · subst hEq
            refine ⟨hInR, ?_⟩
            rw [← hLLowVal, ← hRLowVal, hLowEq]
          · exact hAfter pos hL (by omega)
        · rintro ⟨hAcc, hAll⟩
          have ⟨_, hLowNatEq⟩ := hAll idx.val hInL (Nat.le_refl _)
          have hLowEq : lLow = rLow := UScalar.eq_of_val_eq (by omega)
          apply hTail.mpr
          refine ⟨by simp [hAcc, hLowEq], fun pos hL hGe => hAll pos hL (by omega)⟩
      · rw [hGetR, bind_ok]
        dsimp only
        rw [bind_ok, saturating_add_usize_eq, bind_ok]
        simp only [bind_ok]
        have hTail := ih (UScalar.saturating_add idx 1#usize) false (by omega)
        constructor
        · intro hRest
          have ⟨hFalse, _⟩ := hTail.mp hRest
          exact absurd hFalse (by decide)
        · rintro ⟨_, hAll⟩
          have ⟨hInR, _⟩ := hAll idx.val hInL (Nat.le_refl _)
          omega
    · omega

private theorem eq_ignore_ascii_case_bytes_total (left right : Slice Std.U8) :
    ∃ out : Bool, eq_ignore_ascii_case_bytes left right = ok out := by
  unfold eq_ignore_ascii_case_bytes
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
  exact eq_ignore_ascii_case_bytes_loop_total left right left.val.length 0#usize
    (decide (Slice.len left = Slice.len right)) (by simp)

private theorem eq_ignore_ascii_case_bytes_sound (left right : Slice Std.U8) :
    eq_ignore_ascii_case_bytes left right = ok true ↔
      EqIgnoreAsciiCaseSpec left.val right.val := by
  unfold eq_ignore_ascii_case_bytes EqIgnoreAsciiCaseSpec
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  have hLoop := eq_ignore_ascii_case_bytes_loop_sound left right left.val.length 0#usize
    (decide (Slice.len left = Slice.len right)) (by omega)
  constructor
  · intro hOk
    have ⟨hLenDec, hAll⟩ := hLoop.mp hOk
    rw [decide_eq_true_eq] at hLenDec
    have hLenEq : left.val.length = right.val.length := by
      have hVal := congrArg UScalar.val hLenDec
      simpa [Slice.len] using hVal
    refine ⟨hLenEq, fun idx hL hR => ?_⟩
    have ⟨_, hEq⟩ := hAll idx hL (by omega)
    exact hEq
  · rintro ⟨hLenEq, hAll⟩
    apply hLoop.mpr
    have hSliceLenEq : Slice.len left = Slice.len right := by
      apply UScalar.eq_of_val_eq
      simpa [Slice.len] using hLenEq
    refine ⟨by simp [hSliceLenEq], fun pos hL _ => ?_⟩
    have hR : pos < right.val.length := by omega
    exact ⟨hR, hAll pos hL hR⟩

/-- **Forbidden Response Header Case-Insensitivity Theorem**:
    `pure_http::is_forbidden_response_header` returns `ok true` if and only if
    `name` matches `content-length`, `connection`, or `transfer-encoding` under
    ASCII case-insensitive comparison. -/
theorem is_forbidden_response_header_case_insensitive (headerName : Slice Std.U8) :
    is_forbidden_response_header headerName = ok true ↔
      IsForbiddenResponseHeaderSpec headerName.val := by
  unfold is_forbidden_response_header IsForbiddenResponseHeaderSpec
  simp only [core.array.Array.as_slice, rust_primitives.slice.array_as_slice, bind_ok]
  set s0 : Slice Std.U8 :=
    Array.to_slice (Array.make 14#usize [
      99#u8, 111#u8, 110#u8, 116#u8, 101#u8, 110#u8, 116#u8, 45#u8, 108#u8,
      101#u8, 110#u8, 103#u8, 116#u8, 104#u8
    ])
  set s1 : Slice Std.U8 :=
    Array.to_slice (Array.make 10#usize [
      99#u8, 111#u8, 110#u8, 110#u8, 101#u8, 99#u8, 116#u8, 105#u8, 111#u8,
      110#u8
    ])
  set s2 : Slice Std.U8 :=
    Array.to_slice (Array.make 17#usize [
      116#u8, 114#u8, 97#u8, 110#u8, 115#u8, 102#u8, 101#u8, 114#u8, 45#u8,
      101#u8, 110#u8, 99#u8, 111#u8, 100#u8, 105#u8, 110#u8, 103#u8
    ])
  have hs0Val : s0.val = contentLengthBytes := rfl
  have hs1Val : s1.val = connectionBytes := rfl
  have hs2Val : s2.val = transferEncodingBytes := rfl
  obtain ⟨b0, hb0⟩ := eq_ignore_ascii_case_bytes_total headerName s0
  obtain ⟨b1, hb1⟩ := eq_ignore_ascii_case_bytes_total headerName s1
  obtain ⟨b2, hb2⟩ := eq_ignore_ascii_case_bytes_total headerName s2
  rw [hb0, bind_ok, hb1, bind_ok, hb2, bind_ok]
  constructor
  · intro hOk
    have hOr := ok_bool_inj hOk
    simp only [Bool.or_eq_true] at hOr
    rcases hOr with (h0 | h1) | h2
    · subst h0
      left
      simpa [hs0Val] using (eq_ignore_ascii_case_bytes_sound headerName s0).mp hb0
    · subst h1
      right; left
      simpa [hs1Val] using (eq_ignore_ascii_case_bytes_sound headerName s1).mp hb1
    · subst h2
      right; right
      simpa [hs2Val] using (eq_ignore_ascii_case_bytes_sound headerName s2).mp hb2
  · intro hSpec
    apply congrArg ok
    simp only [Bool.or_eq_true]
    rcases hSpec with h0 | h1 | h2
    · left; left
      have hEq := (eq_ignore_ascii_case_bytes_sound headerName s0).mpr (by simpa [hs0Val] using h0)
      rw [hb0] at hEq
      exact ok_bool_inj hEq
    · left; right
      have hEq := (eq_ignore_ascii_case_bytes_sound headerName s1).mpr (by simpa [hs1Val] using h1)
      rw [hb1] at hEq
      exact ok_bool_inj hEq
    · right
      have hEq := (eq_ignore_ascii_case_bytes_sound headerName s2).mpr (by simpa [hs2Val] using h2)
      rw [hb2] at hEq
      exact ok_bool_inj hEq

/-- **Duplicate `Content-Length` Soundness Theorem (RFC 9112 §6.3)**:
    - When no prior `Content-Length` exists, `next` is accepted.
    - When a prior `existing` equals `next`, `existing` is preserved.
    - When a prior `existing` differs from `next`, the conflict is always rejected (`ok none`). -/
theorem combine_http_content_length_sound (prev : core.option.Option Std.Usize) (next : Std.Usize) :
    match prev with
    | core.option.Option.None =>
        combine_http_content_length prev next = ok (core.option.Option.Some next)
    | core.option.Option.Some existing =>
        (existing = next →
          combine_http_content_length prev next = ok (core.option.Option.Some existing)) ∧
        (existing ≠ next →
          combine_http_content_length prev next = ok core.option.Option.None) := by
  cases prev with
  | none =>
    unfold combine_http_content_length
    rfl
  | some existing =>
    constructor
    · intro hEq
      unfold combine_http_content_length
      simp [hEq]
    · intro hNe
      unfold combine_http_content_length
      simp [hNe]

/-- **Framing Exclusivity Soundness Theorem (RFC 9112 §6.3)**:
    `pure_http::validate_framing_exclusivity` returns `ok true` if and only if
    the message does not simultaneously carry both `Content-Length` and
    `Transfer-Encoding`. -/
theorem validate_framing_exclusivity_sound
    (has_content_length has_transfer_encoding : Bool) :
    validate_framing_exclusivity has_content_length has_transfer_encoding = ok true ↔
      ¬ (has_content_length = true ∧ has_transfer_encoding = true) := by
  unfold validate_framing_exclusivity
  cases has_content_length <;> cases has_transfer_encoding
  · exact ⟨fun _ => by decide, fun _ => rfl⟩
  · exact ⟨fun _ => by decide, fun _ => rfl⟩
  · exact ⟨fun _ => by decide, fun _ => rfl⟩
  · exact ⟨fun h => absurd (ok_bool_inj h) (by decide), fun h => absurd ⟨rfl, rfl⟩ h⟩

/-- **Chunk CRLF Verification Soundness Theorem**:
    `pure_http::verify_chunk_crlf` returns `ok true` if and only if
    `pos + 1 < data.length`, `data[pos] = 13` (`\r`), and `data[pos + 1] = 10` (`\n`). -/
theorem verify_chunk_crlf_sound (data : Slice Std.U8) (pos : Std.Usize) :
    verify_chunk_crlf data pos = ok true ↔ VerifyChunkCrlfSpec data.val pos.val := by
  have h13 : (13#u8 : Std.U8).val = 13 := by decide
  have h10 : (10#u8 : Std.U8).val = 10 := by decide
  unfold verify_chunk_crlf VerifyChunkCrlfSpec
  rcases usize_checked_add_one_cases pos with ⟨_, next, hNextVal, hAddEq⟩ | ⟨hOv, hAddEq⟩
  · rw [hAddEq, bind_ok]
    dsimp only
    rcases slice_get_u8_cases data pos with ⟨h0, hGet0⟩ | ⟨hOut0, hGet0⟩
    · rw [hGet0, bind_ok]
      rcases slice_get_u8_cases data next with ⟨h1, hGet1⟩ | ⟨hOut1, hGet1⟩
      · rw [hGet1, bind_ok]
        dsimp only
        have h1' : pos.val + 1 < data.val.length := by omega
        constructor
        · intro hOk
          have hTrue := ok_bool_inj hOk
          simp only [Bool.and_eq_true, decide_eq_true_eq] at hTrue
          rcases hTrue with ⟨hB0, hB1⟩
          refine ⟨h0, h1', ?_, ?_⟩
          · rw [hB0, h13]
          · have hIdxEq : data.val[pos.val + 1]'h1' = data.val[next.val]'h1 := by
              congr 1; exact hNextVal.symm
            rw [hIdxEq, hB1, h10]
        · rintro ⟨_, _, hV0, hV1⟩
          apply congrArg ok
          simp only [Bool.and_eq_true, decide_eq_true_eq]
          constructor
          · exact UScalar.eq_of_val_eq (by omega)
          · have hIdxEq : data.val[next.val]'h1 = data.val[pos.val + 1]'h1' := by
              congr 1
            rw [hIdxEq]
            exact UScalar.eq_of_val_eq (by omega)
      · rw [hGet1, bind_ok]
        dsimp only
        constructor
        · intro hFalse
          exact absurd (ok_bool_inj hFalse) (by decide)
        · rintro ⟨_, h1', _, _⟩
          omega
    · rw [hGet0, bind_ok]
      rcases slice_get_u8_cases data next with ⟨_, hGet1⟩ | ⟨_, hGet1⟩
      · rw [hGet1, bind_ok]
        dsimp only
        constructor
        · intro hFalse
          exact absurd (ok_bool_inj hFalse) (by decide)
        · rintro ⟨h0, _, _, _⟩
          omega
      · rw [hGet1, bind_ok]
        dsimp only
        constructor
        · intro hFalse
          exact absurd (ok_bool_inj hFalse) (by decide)
        · rintro ⟨h0, _, _, _⟩
          omega
  · rw [hAddEq, bind_ok]
    dsimp only
    have hLenLe : data.val.length ≤ Usize.max := data.property
    constructor
    · intro hFalse
      exact absurd (ok_bool_inj hFalse) (by decide)
    · rintro ⟨_, h1, _, _⟩
      omega

end BuriKernel.Verification.PureHttp
