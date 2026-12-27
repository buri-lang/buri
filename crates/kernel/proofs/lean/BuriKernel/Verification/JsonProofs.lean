import BuriKernel.Verification.JsonSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's JSON Depth & SWAR Escape Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.json.*`), which is called directly by
`crates/diagnostics/src/{json,diagnostics}.rs`:

1. `enter_container_bounded`: `enter_container depth max_depth = ok (some next)`
   implies `next.val = depth.val + 1 ∧ next.val ≤ max_depth.val`, and
   `max_depth.val ≤ depth.val` always returns `ok none`.
2. `quote_or_escape_swar_sound` (via `bv_decide`): `json_escape_mask` matches
   the exact byte-wise check for control bytes `< 0x20`, `"` (`0x22`), and
   `\` (`0x5c`), both for non-emptiness and for the exact lowest matching lane.
3. `quote_or_escape_mask_swar_sound` (via `bv_decide`): `quote_or_escape_mask`
   matches the exact byte-wise check for `"` (`0x22`) and `\` (`0x5c`), both
   for non-emptiness and for the exact lowest matching lane.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.json

namespace BuriKernel.Verification.Json

private theorem ok_opt_usize_inj {a b : Option Std.Usize}
    (hEq : (ok a : RustM (Option Std.Usize)) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-- `enter_container` strictly increments `depth` up to `max_depth`, and
    rejects (`ok none`) whenever `depth ≥ max_depth`. -/
theorem enter_container_bounded (depth max_depth : Std.Usize) :
    (∀ next : Std.Usize,
      enter_container depth max_depth = ok (some next) →
      next.val = depth.val + 1 ∧ next.val ≤ max_depth.val) ∧
    (max_depth.val ≤ depth.val →
      enter_container depth max_depth = ok none) := by
  constructor
  · intro next hEq
    unfold enter_container at hEq
    by_cases hLt : depth < max_depth
    · have hLtVal : depth.val < max_depth.val := by simpa [UScalar.lt_equiv] using hLt
      simp only [hLt, ↓reduceIte] at hEq
      unfold core.num.Usize.checked_add core.num.Usize.overflowing_add
        rust_primitives.arithmetic.overflowing_add_usize at hEq
      rw [bind_ok] at hEq
      have hSpec := UScalar.overflowing_add_eq depth 1#usize
      dsimp only at hSpec
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      have hNotOv : ¬ (depth.val + (1#usize : Std.Usize).val > UScalar.max .Usize) := by
        have hMaxLt := max_depth.hBounds
        have hMaxEq : UScalar.max .Usize = 2 ^ UScalarTy.Usize.numBits - 1 := by
          rcases System.Platform.numBits_eq with hBits | hBits <;>
            simp [UScalar.max, UScalarTy.numBits, hBits]
        omega
      simp only [hNotOv, ↓reduceIte] at hSpec
      rcases hSpec with ⟨hFst, hSnd⟩
      have hRes :
          (if (UScalar.overflowing_add depth 1#usize).2 = true then ok none
           else ok (some (UScalar.overflowing_add depth 1#usize).1)) = ok (some next) := hEq
      rw [hSnd] at hRes
      simp only [Bool.false_eq_true, ↓reduceIte] at hRes
      have hNextEq := Option.some.inj (ok_opt_usize_inj hRes)
      subst hNextEq
      omega
    · simp only [hLt, ↓reduceIte] at hEq
      cases ok_opt_usize_inj hEq
  · intro hGe
    unfold enter_container
    have hNotLt : ¬ (depth < max_depth) := by
      simp only [UScalar.lt_equiv]
      omega
    simp [hNotLt]

private def swarBelowBv (v : BitVec 64) (n : BitVec 64) : BitVec 64 :=
  (v - 0x0101010101010101#64 * n) &&& ~~~v &&& 0x8080808080808080#64

private def jsonEscapeMaskBv (v : BitVec 64) : BitVec 64 :=
  swarBelowBv (v ^^^ (0x0101010101010101#64 * 0x22#64)) 1#64 |||
  swarBelowBv (v ^^^ (0x0101010101010101#64 * 0x5c#64)) 1#64 |||
  swarBelowBv v 0x20#64

private def quoteOrEscapeMaskBv (v : BitVec 64) : BitVec 64 :=
  swarBelowBv (v ^^^ (0x0101010101010101#64 * 0x22#64)) 1#64 |||
  swarBelowBv (v ^^^ (0x0101010101010101#64 * 0x5c#64)) 1#64

private theorem bv_json_escape_has (v : BitVec 64) :
    (jsonEscapeMaskBv v != 0#64) = hasJsonEscape v := by
  unfold jsonEscapeMaskBv swarBelowBv hasJsonEscape isJsonEscapeByte byteAt
  bv_decide

private theorem bv_json_escape_first_lane (v : BitVec 64) :
    maskFirstLane (jsonEscapeMaskBv v) = firstMatchingLane isJsonEscapeByte v := by
  unfold maskFirstLane firstMatchingLane
  have h0 : ((jsonEscapeMaskBv v &&& 0x00000000000000ff#64) != 0#64) =
      isJsonEscapeByte (byteAt v 0) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h1 : (¬ isJsonEscapeByte (byteAt v 0)) →
      ((jsonEscapeMaskBv v &&& 0x000000000000ff00#64) != 0#64) =
      isJsonEscapeByte (byteAt v 1) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h2 : (¬ isJsonEscapeByte (byteAt v 0)) → (¬ isJsonEscapeByte (byteAt v 1)) →
      ((jsonEscapeMaskBv v &&& 0x0000000000ff0000#64) != 0#64) =
      isJsonEscapeByte (byteAt v 2) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h3 : (¬ isJsonEscapeByte (byteAt v 0)) → (¬ isJsonEscapeByte (byteAt v 1)) →
      (¬ isJsonEscapeByte (byteAt v 2)) →
      ((jsonEscapeMaskBv v &&& 0x00000000ff000000#64) != 0#64) =
      isJsonEscapeByte (byteAt v 3) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h4 : (¬ isJsonEscapeByte (byteAt v 0)) → (¬ isJsonEscapeByte (byteAt v 1)) →
      (¬ isJsonEscapeByte (byteAt v 2)) → (¬ isJsonEscapeByte (byteAt v 3)) →
      ((jsonEscapeMaskBv v &&& 0x000000ff00000000#64) != 0#64) =
      isJsonEscapeByte (byteAt v 4) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h5 : (¬ isJsonEscapeByte (byteAt v 0)) → (¬ isJsonEscapeByte (byteAt v 1)) →
      (¬ isJsonEscapeByte (byteAt v 2)) → (¬ isJsonEscapeByte (byteAt v 3)) →
      (¬ isJsonEscapeByte (byteAt v 4)) →
      ((jsonEscapeMaskBv v &&& 0x0000ff0000000000#64) != 0#64) =
      isJsonEscapeByte (byteAt v 5) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h6 : (¬ isJsonEscapeByte (byteAt v 0)) → (¬ isJsonEscapeByte (byteAt v 1)) →
      (¬ isJsonEscapeByte (byteAt v 2)) → (¬ isJsonEscapeByte (byteAt v 3)) →
      (¬ isJsonEscapeByte (byteAt v 4)) → (¬ isJsonEscapeByte (byteAt v 5)) →
      ((jsonEscapeMaskBv v &&& 0x00ff000000000000#64) != 0#64) =
      isJsonEscapeByte (byteAt v 6) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  have h7 : (¬ isJsonEscapeByte (byteAt v 0)) → (¬ isJsonEscapeByte (byteAt v 1)) →
      (¬ isJsonEscapeByte (byteAt v 2)) → (¬ isJsonEscapeByte (byteAt v 3)) →
      (¬ isJsonEscapeByte (byteAt v 4)) → (¬ isJsonEscapeByte (byteAt v 5)) →
      (¬ isJsonEscapeByte (byteAt v 6)) →
      ((jsonEscapeMaskBv v &&& 0xff00000000000000#64) != 0#64) =
      isJsonEscapeByte (byteAt v 7) := by
    unfold jsonEscapeMaskBv swarBelowBv isJsonEscapeByte byteAt; bv_decide
  rw [h0]
  by_cases c0 : isJsonEscapeByte (byteAt v 0) = true
  · simp [c0]
  · simp only [c0, h1 c0]
    by_cases c1 : isJsonEscapeByte (byteAt v 1) = true
    · simp [c1]
    · simp only [c1, h2 c0 c1]
      by_cases c2 : isJsonEscapeByte (byteAt v 2) = true
      · simp [c2]
      · simp only [c2, h3 c0 c1 c2]
        by_cases c3 : isJsonEscapeByte (byteAt v 3) = true
        · simp [c3]
        · simp only [c3, h4 c0 c1 c2 c3]
          by_cases c4 : isJsonEscapeByte (byteAt v 4) = true
          · simp [c4]
          · simp only [c4, h5 c0 c1 c2 c3 c4]
            by_cases c5 : isJsonEscapeByte (byteAt v 5) = true
            · simp [c5]
            · simp only [c5, h6 c0 c1 c2 c3 c4 c5]
              by_cases c6 : isJsonEscapeByte (byteAt v 6) = true
              · simp [c6]
              · simp only [c6, h7 c0 c1 c2 c3 c4 c5 c6]

private theorem bv_quote_or_escape_has (v : BitVec 64) :
    (quoteOrEscapeMaskBv v != 0#64) = hasQuoteOrEscape v := by
  unfold quoteOrEscapeMaskBv swarBelowBv hasQuoteOrEscape isQuoteOrEscapeByte byteAt
  bv_decide

private theorem bv_quote_or_escape_first_lane (v : BitVec 64) :
    maskFirstLane (quoteOrEscapeMaskBv v) = firstMatchingLane isQuoteOrEscapeByte v := by
  unfold maskFirstLane firstMatchingLane
  have h0 : ((quoteOrEscapeMaskBv v &&& 0x00000000000000ff#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 0) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h1 : (¬ isQuoteOrEscapeByte (byteAt v 0)) →
      ((quoteOrEscapeMaskBv v &&& 0x000000000000ff00#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 1) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h2 : (¬ isQuoteOrEscapeByte (byteAt v 0)) → (¬ isQuoteOrEscapeByte (byteAt v 1)) →
      ((quoteOrEscapeMaskBv v &&& 0x0000000000ff0000#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 2) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h3 : (¬ isQuoteOrEscapeByte (byteAt v 0)) → (¬ isQuoteOrEscapeByte (byteAt v 1)) →
      (¬ isQuoteOrEscapeByte (byteAt v 2)) →
      ((quoteOrEscapeMaskBv v &&& 0x00000000ff000000#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 3) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h4 : (¬ isQuoteOrEscapeByte (byteAt v 0)) → (¬ isQuoteOrEscapeByte (byteAt v 1)) →
      (¬ isQuoteOrEscapeByte (byteAt v 2)) → (¬ isQuoteOrEscapeByte (byteAt v 3)) →
      ((quoteOrEscapeMaskBv v &&& 0x000000ff00000000#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 4) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h5 : (¬ isQuoteOrEscapeByte (byteAt v 0)) → (¬ isQuoteOrEscapeByte (byteAt v 1)) →
      (¬ isQuoteOrEscapeByte (byteAt v 2)) → (¬ isQuoteOrEscapeByte (byteAt v 3)) →
      (¬ isQuoteOrEscapeByte (byteAt v 4)) →
      ((quoteOrEscapeMaskBv v &&& 0x0000ff0000000000#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 5) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h6 : (¬ isQuoteOrEscapeByte (byteAt v 0)) → (¬ isQuoteOrEscapeByte (byteAt v 1)) →
      (¬ isQuoteOrEscapeByte (byteAt v 2)) → (¬ isQuoteOrEscapeByte (byteAt v 3)) →
      (¬ isQuoteOrEscapeByte (byteAt v 4)) → (¬ isQuoteOrEscapeByte (byteAt v 5)) →
      ((quoteOrEscapeMaskBv v &&& 0x00ff000000000000#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 6) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  have h7 : (¬ isQuoteOrEscapeByte (byteAt v 0)) → (¬ isQuoteOrEscapeByte (byteAt v 1)) →
      (¬ isQuoteOrEscapeByte (byteAt v 2)) → (¬ isQuoteOrEscapeByte (byteAt v 3)) →
      (¬ isQuoteOrEscapeByte (byteAt v 4)) → (¬ isQuoteOrEscapeByte (byteAt v 5)) →
      (¬ isQuoteOrEscapeByte (byteAt v 6)) →
      ((quoteOrEscapeMaskBv v &&& 0xff00000000000000#64) != 0#64) =
      isQuoteOrEscapeByte (byteAt v 7) := by
    unfold quoteOrEscapeMaskBv swarBelowBv isQuoteOrEscapeByte byteAt; bv_decide
  rw [h0]
  by_cases c0 : isQuoteOrEscapeByte (byteAt v 0) = true
  · simp [c0]
  · simp only [c0, h1 c0]
    by_cases c1 : isQuoteOrEscapeByte (byteAt v 1) = true
    · simp [c1]
    · simp only [c1, h2 c0 c1]
      by_cases c2 : isQuoteOrEscapeByte (byteAt v 2) = true
      · simp [c2]
      · simp only [c2, h3 c0 c1 c2]
        by_cases c3 : isQuoteOrEscapeByte (byteAt v 3) = true
        · simp [c3]
        · simp only [c3, h4 c0 c1 c2 c3]
          by_cases c4 : isQuoteOrEscapeByte (byteAt v 4) = true
          · simp [c4]
          · simp only [c4, h5 c0 c1 c2 c3 c4]
            by_cases c5 : isQuoteOrEscapeByte (byteAt v 5) = true
            · simp [c5]
            · simp only [c5, h6 c0 c1 c2 c3 c4 c5]
              by_cases c6 : isQuoteOrEscapeByte (byteAt v 6) = true
              · simp [c6]
              · simp only [c6, h7 c0 c1 c2 c3 c4 c5 c6]

private theorem u64_eq_of_bv_eq {a b : Std.U64} (h : a.bv = b.bv) : a = b := by
  cases a; cases b; simpa using h

private theorem ones_bv_eq : ONES.bv = 0x0101010101010101#64 := by
  unfold ONES; decide

private theorem highs_bv_eq : HIGHS.bv = 0x8080808080808080#64 := by
  unfold HIGHS; decide

private theorem swar_below_eval (v : Std.U64) (n : Std.U8) :
    swar_below v n = ok ⟨swarBelowBv v.bv (U64.bv (UScalar.cast .U64 n))⟩ := by
  unfold swar_below swarBelowBv
  unfold core.num.U64.wrapping_mul rust_primitives.arithmetic.wrapping_mul_u64
  unfold core.num.U64.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u64
  simp only [lift, bind_ok]
  apply congrArg ok
  apply u64_eq_of_bv_eq
  change ((v.bv - ONES.bv * U64.bv (UScalar.cast .U64 n)) &&& ~~~v.bv &&& HIGHS.bv) = _
  rw [ones_bv_eq, highs_bv_eq]

/-- SWAR `json_escape_mask` matches the exact byte-wise check for ASCII control
    bytes (`< 0x20`), `"` (`0x22`), and `\` (`0x5c`), both for detection and
    for locating the exact first matching byte lane. -/
theorem quote_or_escape_swar_sound (v : Std.U64) :
    ∃ mask : Std.U64,
      json_escape_mask v = ok mask ∧
      (mask.bv != 0#64) = hasJsonEscape v.bv ∧
      maskFirstLane mask.bv = firstMatchingLane isJsonEscapeByte v.bv := by
  have hMask : json_escape_mask v = ok ⟨jsonEscapeMaskBv v.bv⟩ := by
    unfold json_escape_mask
    unfold core.num.U64.wrapping_mul rust_primitives.arithmetic.wrapping_mul_u64
    simp only [lift, swar_below_eval, bind_ok]
    apply congrArg ok
    apply u64_eq_of_bv_eq
    have h34 : U64.bv (UScalar.cast .U64 34#u8) = 0x22#64 := by decide
    have h92 : U64.bv (UScalar.cast .U64 92#u8) = 0x5c#64 := by decide
    have h1 : U64.bv (UScalar.cast .U64 1#u8) = 1#64 := by decide
    have h32 : U64.bv (UScalar.cast .U64 32#u8) = 0x20#64 := by decide
    change swarBelowBv (v.bv ^^^ (ONES.bv * U64.bv (UScalar.cast .U64 34#u8)))
        (U64.bv (UScalar.cast .U64 1#u8)) |||
      swarBelowBv (v.bv ^^^ (ONES.bv * U64.bv (UScalar.cast .U64 92#u8)))
        (U64.bv (UScalar.cast .U64 1#u8)) |||
      swarBelowBv v.bv (U64.bv (UScalar.cast .U64 32#u8)) = jsonEscapeMaskBv v.bv
    rw [ones_bv_eq, h34, h92, h1, h32]
    rfl
  exact ⟨⟨jsonEscapeMaskBv v.bv⟩, hMask, bv_json_escape_has v.bv, bv_json_escape_first_lane v.bv⟩

/-- SWAR `quote_or_escape_mask` matches the exact byte-wise check for `"`
    (`0x22`) and `\` (`0x5c`), both for detection and for locating the exact
    first matching byte lane. -/
theorem quote_or_escape_mask_swar_sound (v : Std.U64) :
    ∃ mask : Std.U64,
      quote_or_escape_mask v = ok mask ∧
      (mask.bv != 0#64) = hasQuoteOrEscape v.bv ∧
      maskFirstLane mask.bv = firstMatchingLane isQuoteOrEscapeByte v.bv := by
  have hMask : quote_or_escape_mask v = ok ⟨quoteOrEscapeMaskBv v.bv⟩ := by
    unfold quote_or_escape_mask
    unfold core.num.U64.wrapping_mul rust_primitives.arithmetic.wrapping_mul_u64
    simp only [lift, swar_below_eval, bind_ok]
    apply congrArg ok
    apply u64_eq_of_bv_eq
    have h34 : U64.bv (UScalar.cast .U64 34#u8) = 0x22#64 := by decide
    have h92 : U64.bv (UScalar.cast .U64 92#u8) = 0x5c#64 := by decide
    have h1 : U64.bv (UScalar.cast .U64 1#u8) = 1#64 := by decide
    change swarBelowBv (v.bv ^^^ (ONES.bv * U64.bv (UScalar.cast .U64 34#u8)))
        (U64.bv (UScalar.cast .U64 1#u8)) |||
      swarBelowBv (v.bv ^^^ (ONES.bv * U64.bv (UScalar.cast .U64 92#u8)))
        (U64.bv (UScalar.cast .U64 1#u8)) = quoteOrEscapeMaskBv v.bv
    rw [ones_bv_eq, h34, h92, h1]
    rfl
  exact ⟨⟨quoteOrEscapeMaskBv v.bv⟩, hMask, bv_quote_or_escape_has v.bv,
    bv_quote_or_escape_first_lane v.bv⟩

end BuriKernel.Verification.Json
