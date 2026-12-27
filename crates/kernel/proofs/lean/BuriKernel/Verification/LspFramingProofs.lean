import BuriKernel.Verification.LspFramingSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's LSP Framing & Lifecycle Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.lsp_framing.*`), which is called directly by
`cli/src/language_server/{mod.rs, state.rs}`:

1. `combine_content_length_sound`: whenever `combine_content_length` returns
   `ok (some len)`, we have `len <= max_bytes` and any previous `Content-Length`
   header `prev = some p` must equal `len` (conflicting duplicates are rejected).
2. `lifecycle_exit_orderly_iff_shutdown`: for any non-exited lifecycle state,
   `exit_code == Some(0)` after `exit` iff the prior state was `ShuttingDown`,
   and `Exited` is absorbing under `initialize`, `shutdown`, and `exit`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.lsp_framing
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.LspFraming

private theorem ok_inj {α : Type _} {a b : α} (h : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM h
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-- Soundness of Hax-extracted `lsp_framing.combine_content_length`:
    returns `ok (some len)` only when `len <= max_bytes` and every prior
    `Content-Length` header in the same block agrees with `len`. -/
theorem combine_content_length_sound
    (prev : core.option.Option Std.Usize)
    (next maxBytes len : Std.Usize)
    (hOk : combine_content_length prev next maxBytes = ok (core.option.Option.Some len)) :
    CombineContentLengthSpec prev next maxBytes len := by
  unfold combine_content_length at hOk
  by_cases hGt : next > maxBytes
  · simp [hGt] at hOk
  · simp only [hGt, ↓reduceIte] at hOk
    have hLe : next.val ≤ maxBytes.val := by
      have hNotGt : ¬ (maxBytes.val < next.val) := by
        simpa [gt_iff_lt, UScalar.lt_equiv] using hGt
      omega
    cases prev with
    | none =>
      have hEq := ok_inj hOk
      injection hEq with hLenEq
      subst hLenEq
      refine ⟨rfl, hLe, ?_⟩
      intro p hPrev; cases hPrev
    | some existing =>
      by_cases hMatch : existing = next
      · simp only [hMatch, ↓reduceIte] at hOk
        have hEq := ok_inj hOk
        injection hEq with hLenEq
        subst hLenEq
        refine ⟨rfl, hLe, ?_⟩
        intro p hPrev
        injection hPrev with hPEq
        rw [← hPEq, hMatch]
      · simp only [hMatch, ↓reduceIte] at hOk
        have hEq := ok_inj hOk
        cases hEq

/-- Soundness of Hax-extracted `lsp_framing.Lifecycle`:
    1. From any non-exited state (`exit_code = none`), calling `exit` yields
       `exit_code = some 0` iff the prior state was `ShuttingDown`.
    2. `Exited orderly` is absorbing under `initialize`, `shutdown`, and `exit`. -/
theorem lifecycle_exit_orderly_iff_shutdown :
    (∀ (state : Lifecycle),
      Lifecycle.exit_code state = ok core.option.Option.None →
      ((do
          let next ← Lifecycle.exit state
          Lifecycle.exit_code next) = ok (core.option.Option.Some 0#i32) ↔
        state = Lifecycle.ShuttingDown)) ∧
    (∀ (orderly : Bool), LifecycleExitedAbsorbing orderly) := by
  constructor
  · intro state hNotExited
    cases state with
    | New =>
      simp only [Lifecycle.exit, Lifecycle.exit_step, Lifecycle.exit_code, bind_ok]
      constructor
      · intro h0
        have hEq := ok_inj h0
        injection hEq with hVal
        have : (1#i32 : Std.I32) ≠ 0#i32 := by decide
        exact False.elim (this hVal)
      · intro hEq; cases hEq
    | Running =>
      simp only [Lifecycle.exit, Lifecycle.exit_step, Lifecycle.exit_code, bind_ok]
      constructor
      · intro h0
        have hEq := ok_inj h0
        injection hEq with hVal
        have : (1#i32 : Std.I32) ≠ 0#i32 := by decide
        exact False.elim (this hVal)
      · intro hEq; cases hEq
    | ShuttingDown =>
      simp [Lifecycle.exit, Lifecycle.exit_step, Lifecycle.exit_code, bind_ok]
    | Exited orderly =>
      cases orderly <;> simp [Lifecycle.exit_code] at hNotExited <;>
        (have hEq := ok_inj hNotExited; cases hEq)
  · intro orderly
    refine ⟨?_, ?_, ?_⟩
    · simp [Lifecycle.initialize, Lifecycle.initialize_step]
    · simp [Lifecycle.shutdown, Lifecycle.shutdown_step]
    · simp [Lifecycle.exit, Lifecycle.exit_step]

end BuriKernel.Verification.LspFraming
