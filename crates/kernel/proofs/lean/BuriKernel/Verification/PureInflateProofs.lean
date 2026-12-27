import BuriKernel.Verification.PureInflateSpec

/-!
# First-Principles Soundness Proofs for Buri's Runtime DEFLATE Inflate Cap Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.pure_inflate.*`), which is shared directly with
`cli/runtime/image.rs` via `cli/runtime/pure_inflate.rs`:

1. `can_append_within_cap_sound`: `can_append_within_cap` returns `ok true` iff
   `current_len + add_len ≤ cap` in unbounded natural numbers (no `usize` overflow
   and no cap overshoot).
2. `validate_lz77_copy_sound`: `validate_lz77_copy` returns `ok true` iff
   `0 < dist ≤ out_len` and `out_len + length ≤ cap` in unbounded natural numbers.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.pure_inflate

namespace BuriKernel.Verification.PureInflate

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem usize_checked_add_cases (a b : Std.Usize) :
    (a.val + b.val ≤ Usize.max ∧
      ∃ sum : Std.Usize, sum.val = a.val + b.val ∧
        core.num.Usize.checked_add a b = ok (core.option.Option.Some sum)) ∨
    (Usize.max < a.val + b.val ∧
      core.num.Usize.checked_add a b = ok core.option.Option.None) := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize, bind_ok]
  have hMax : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
    simp [Usize.max, Usize.numBits]
  have hPos : 0 < 2 ^ UScalarTy.Usize.numBits := Nat.two_pow_pos _
  by_cases hOv : a.val + b.val ≥ 2 ^ UScalarTy.Usize.numBits
  · right
    have hOvTrue : (UScalar.overflowing_add a b).2 = true := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_true_eq]
      exact hOv
    refine ⟨by omega, ?_⟩
    cases hPair : UScalar.overflowing_add a b with
    | mk sum ov =>
      rw [hPair] at hOvTrue
      subst hOvTrue
      rfl
  · left
    have hOvFalse : (UScalar.overflowing_add a b).2 = false := by
      simp only [UScalar.overflowing_add, BitVec.uaddOverflow, decide_eq_false_iff_not]
      exact hOv
    refine ⟨by omega, (UScalar.overflowing_add a b).1, ?_, ?_⟩
    · have hAddMod : (UScalar.overflowing_add a b).1.val = (a.val + b.val) % 2 ^ UScalarTy.Usize.numBits := by
        unfold UScalar.overflowing_add
        exact BitVec.toNat_add a.bv b.bv
      rw [hAddMod]
      exact Nat.mod_eq_of_lt (by omega)
    · cases hPair : UScalar.overflowing_add a b with
      | mk sum ov =>
        rw [hPair] at hOvFalse
        subst hOvFalse
        rfl

/-- **Cap-Append Soundness**: `pure_inflate::can_append_within_cap` returns
    `ok true` if and only if `current_len.val + add_len.val ≤ cap.val` in
    unbounded natural numbers (excluding both cap overshoot and `usize` overflow). -/
theorem can_append_within_cap_sound (current_len add_len cap : Std.Usize) :
    can_append_within_cap current_len add_len cap = ok true ↔
      CanAppendWithinCapSpec current_len.val add_len.val cap.val := by
  unfold can_append_within_cap CanAppendWithinCapSpec
  rcases usize_checked_add_cases current_len add_len with ⟨hNoOv, sum, hSumVal, hAddEq⟩ | ⟨hOv, hAddEq⟩
  · rw [hAddEq, bind_ok]
    dsimp only
    constructor
    · intro hOk
      have hLe : decide (sum ≤ cap) = true := ok_bool_inj hOk
      rw [decide_eq_true_eq, UScalar.le_equiv, hSumVal] at hLe
      exact hLe
    · intro hLe
      apply congrArg ok
      rw [decide_eq_true_eq, UScalar.le_equiv, hSumVal]
      exact hLe
  · rw [hAddEq, bind_ok]
    dsimp only
    have hCapLe : cap.val ≤ Usize.max := by
      have hB := cap.hBounds
      have hMax : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
        simp [Usize.max, Usize.numBits]
      omega
    constructor
    · intro hFalse
      exact absurd (ok_bool_inj hFalse) (by decide)
    · intro hLe
      omega

/-- **LZ77 Back-Reference Copy Soundness**: `pure_inflate::validate_lz77_copy`
    returns `ok true` if and only if `0 < dist ≤ out_len` and
    `out_len + length ≤ cap` in unbounded natural numbers. -/
theorem validate_lz77_copy_sound (out_len dist length cap : Std.Usize) :
    validate_lz77_copy out_len dist length cap = ok true ↔
      ValidLz77CopySpec out_len.val dist.val length.val cap.val := by
  unfold validate_lz77_copy ValidLz77CopySpec
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  have hTotal : ∃ b : Bool, can_append_within_cap out_len length cap = ok b := by
    unfold can_append_within_cap
    rcases usize_checked_add_cases out_len length with ⟨_, sum, _, hAddEq⟩ | ⟨_, hAddEq⟩
    · exact ⟨decide (sum ≤ cap), by rw [hAddEq, bind_ok]⟩
    · exact ⟨false, by rw [hAddEq, bind_ok]⟩
  obtain ⟨b, hCapEq⟩ := hTotal
  rw [hCapEq, bind_ok]
  constructor
  · intro hOk
    have hTrue := ok_bool_inj hOk
    simp only [Bool.and_eq_true, decide_eq_true_eq, gt_iff_lt, UScalar.lt_equiv,
      UScalar.le_equiv, hZero] at hTrue
    rcases hTrue with ⟨⟨hDistPos, hDistLe⟩, hbTrue⟩
    rw [hbTrue] at hCapEq
    have hWithin := (can_append_within_cap_sound out_len length cap).mp hCapEq
    exact ⟨hDistPos, hDistLe, hWithin⟩
  · rintro ⟨hDistPos, hDistLe, hWithin⟩
    have hCapTrue := (can_append_within_cap_sound out_len length cap).mpr hWithin
    rw [hCapEq] at hCapTrue
    have hbTrue : b = true := ok_bool_inj hCapTrue
    apply congrArg ok
    simp only [Bool.and_eq_true, decide_eq_true_eq, gt_iff_lt, UScalar.lt_equiv,
      UScalar.le_equiv, hZero, hbTrue, and_true]
    exact ⟨hDistPos, hDistLe⟩

end BuriKernel.Verification.PureInflate
