import BuriKernel.Verification.ProcessSignalSpec

/-!
# First-Principles Soundness Proofs for Buri's Signal/PID Handoff State Machine

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.process_signal.*`), which is called directly by
`cli/src/commands/run.rs::stopping`:

1. `process_signal_never_signals_pid_zero`: `on_signal_in_state` NEVER returns
   `some 0#i32` for any state or signal — preventing accidental `kill(0, sig)`
   broadcast to the entire process group.
2. `process_signal_spawn_pid_zero_guard`: `on_spawn_in_state` with any `pid ≤ 0`
   refuses to publish an invalid pid and returns `(0, none)`.
3. `process_signal_exactly_once_delivery`: across BOTH race interleavings
   (signal-then-spawn and spawn-then-signal, for every `pid > 0` and `sig > 0`),
   the final state is `pid` and the signal `sig` is delivered to `pid`
   **exactly once** (never lost, never duplicated).
4. `wait_exit_code_sound`: `wait_exit_code` returns the exit code on normal exit,
   `128 + sig` on signal termination, and `128` if neither is present.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.process_signal

namespace BuriKernel.Verification.ProcessSignal

private theorem i32_min_val : IScalar.min IScalarTy.I32 = -(2 ^ 31 : Int) := by
  rw [IScalar.min_def]
  simp [IScalarTy.numBits]

private theorem i32_max_val : IScalar.max IScalarTy.I32 = 2 ^ 31 - 1 := by
  rw [IScalar.max_def]
  simp [IScalarTy.numBits]

private theorem i32_saturating_neg_of_pos (x : Std.I32) (hPos : x.val > 0) :
    ∃ r, core.num.I32.saturating_sub 0#i32 x = ok r ∧ r.val = -x.val := by
  unfold core.num.I32.saturating_sub rust_primitives.arithmetic.saturating_sub_i32
  have h0 : (0#i32 : Std.I32).val = 0 := by decide
  have hXMax : x.val ≤ 2 ^ 31 - 1 := by
    have := x.hmax
    simp only [IScalarTy.numBits] at this
    omega
  refine ⟨IScalar.saturating_sub 0#i32 x, rfl, ?_⟩
  change (BitVec.ofInt IScalarTy.I32.numBits
    (Max.max (IScalar.min IScalarTy.I32)
      (Min.min (IScalar.max IScalarTy.I32) ((0#i32 : Std.I32).val - x.val)))).toInt = -x.val
  rw [i32_min_val, i32_max_val, h0]
  have hClamp : Max.max (-(2 ^ 31 : Int)) (Min.min (2 ^ 31 - 1 : Int) (0 - x.val)) = -x.val := by
    omega
  rw [hClamp, BitVec.toInt_ofInt]
  simp only [IScalarTy.numBits]
  exact Int.bmod_eq_of_le (by omega) (by omega)

private theorem i32_saturating_neg_of_neg_gt_min (x : Std.I32)
    (hNeg : x.val < 0) (hGtMin : -(2 ^ 31 : Int) < x.val) :
    ∃ r, core.num.I32.saturating_sub 0#i32 x = ok r ∧ r.val = -x.val := by
  unfold core.num.I32.saturating_sub rust_primitives.arithmetic.saturating_sub_i32
  have h0 : (0#i32 : Std.I32).val = 0 := by decide
  refine ⟨IScalar.saturating_sub 0#i32 x, rfl, ?_⟩
  change (BitVec.ofInt IScalarTy.I32.numBits
    (Max.max (IScalar.min IScalarTy.I32)
      (Min.min (IScalar.max IScalarTy.I32) ((0#i32 : Std.I32).val - x.val)))).toInt = -x.val
  rw [i32_min_val, i32_max_val, h0]
  have hClamp : Max.max (-(2 ^ 31 : Int)) (Min.min (2 ^ 31 - 1 : Int) (0 - x.val)) = -x.val := by
    omega
  rw [hClamp, BitVec.toInt_ofInt]
  simp only [IScalarTy.numBits]
  exact Int.bmod_eq_of_le (by omega) (by omega)

/-- **Never-Signal-PID-Zero Theorem**: For EVERY `state : i32` and EVERY
    `sig : i32`, Hax-extracted `process_signal.on_signal_in_state state sig`
    NEVER returns `some 0#i32` as the pid to signal. -/
theorem process_signal_never_signals_pid_zero (state sig : Std.I32) :
    ∃ next target,
      on_signal_in_state state sig = ok (next, target) ∧
      target ≠ some 0#i32 := by
  unfold on_signal_in_state
  by_cases hStatePos : state > 0#i32
  · simp only [hStatePos, ↓reduceIte]
    refine ⟨state, some state, rfl, ?_⟩
    intro hEq
    have hZero : state = 0#i32 := Option.some.inj hEq
    subst hZero
    exact (by decide : ¬ ((0#i32 : Std.I32) > 0#i32)) hStatePos
  · simp only [hStatePos, ↓reduceIte]
    by_cases hSigPos : sig > 0#i32
    · have hSigVal : sig.val > 0 := by
        have h0 : (0#i32 : Std.I32).val = 0 := by decide
        have : sig.val > (0#i32 : Std.I32).val := hSigPos
        omega
      obtain ⟨negSig, hNeg, _⟩ := i32_saturating_neg_of_pos sig hSigVal
      simp only [hSigPos, ↓reduceIte, hNeg, bind_ok]
      exact ⟨negSig, none, rfl, by simp⟩
    · simp only [hSigPos, ↓reduceIte]
      exact ⟨state, none, rfl, by simp⟩

/-- **Spawn PID-Zero Guard Theorem**: For any non-positive `pid ≤ 0` and any
    `state`, `process_signal.on_spawn_in_state state pid` refuses to publish
    an invalid pid and returns `ok (0#i32, none)`. -/
theorem process_signal_spawn_pid_zero_guard (state pid : Std.I32) (hNonPos : pid.val ≤ 0) :
    on_spawn_in_state state pid = ok (0#i32, none) := by
  unfold on_spawn_in_state
  have hNotPos : ¬ (pid > 0#i32) := by
    intro hGt
    have h0 : (0#i32 : Std.I32).val = 0 := by decide
    have : pid.val > (0#i32 : Std.I32).val := hGt
    omega
  simp only [hNotPos, ↓reduceIte]

/-- **Exactly-Once Signal Delivery Theorem**: Across BOTH race interleavings
    from `initialState = 0#i32` with any valid `pid > 0` and `sig > 0`:
    1. Signal-then-spawn: `on_signal_in_state 0 sig` defers (`none`), and
       `on_spawn_in_state s1 pid` publishes `pid` and delivers `some sig`.
    2. Spawn-then-signal: `on_spawn_in_state 0 pid` publishes `pid` with `none`,
       and `on_signal_in_state s1 sig` forwards to `some pid`.
    In both interleavings the final state is `pid` and the signal reaches `pid`
    exactly once. -/
theorem process_signal_exactly_once_delivery (pid sig : Std.I32)
    (hPidPos : pid.val > 0) (hSigPos : sig.val > 0) :
    (do
      let (s1, p1) ← on_signal_in_state initialState sig
      let (s2, sig2) ← on_spawn_in_state s1 pid
      ok (s2, p1, sig2)) = ok (pid, none, some sig) ∧
    (do
      let (s1, sig1) ← on_spawn_in_state initialState pid
      let (s2, p2) ← on_signal_in_state s1 sig
      ok (s2, sig1, p2)) = ok (pid, none, some pid) := by
  have h0Val : (0#i32 : Std.I32).val = 0 := by decide
  have hPidGt0 : pid > 0#i32 := by change pid.val > (0#i32 : Std.I32).val; omega
  have hSigGt0 : sig > 0#i32 := by change sig.val > (0#i32 : Std.I32).val; omega
  constructor
  · -- Interleaving 1: signal-then-spawn
    unfold initialState on_signal_in_state on_spawn_in_state
    obtain ⟨negSig, hNeg1, hNeg1Val⟩ := i32_saturating_neg_of_pos sig hSigPos
    have hNegSigGtMin : -(2 ^ 31 : Int) < negSig.val := by
      have hMax := sig.hmax
      simp only [IScalarTy.numBits] at hMax
      omega
    obtain ⟨posSig, hNeg2, hNeg2Val⟩ :=
      i32_saturating_neg_of_neg_gt_min negSig (by omega) hNegSigGtMin
    have hPosSigEq : posSig = sig := by
      apply IScalar.eq_of_val_eq
      omega
    have hNegSigValLt0 : negSig.val < 0 := by omega
    simp [hSigGt0, hNeg1, hPidPos, hNegSigValLt0, hNeg2, hPosSigEq]
  · -- Interleaving 2: spawn-then-signal
    unfold initialState on_spawn_in_state on_signal_in_state
    simp [hPidGt0, hPidPos]

/-- **Wait Exit Code Soundness Theorem**: Hax-extracted
    `process_signal.wait_exit_code` returns the exit code on normal exit,
    `128 + sig` for a signal termination (with `0 ≤ sig ≤ 64`), and `128`
    when neither is present. -/
theorem wait_exit_code_sound :
    (∀ code signaled, wait_exit_code (some code) signaled = ok code) ∧
    (wait_exit_code none none = ok 128#i32) ∧
    (∀ sig : Std.I32, 0 ≤ sig.val → sig.val ≤ 64 →
      ∃ code, wait_exit_code none (some sig) = ok code ∧ code.val = 128 + sig.val) := by
  refine ⟨?_, ?_, ?_⟩
  · intro code signaled
    unfold wait_exit_code
    rfl
  · unfold wait_exit_code
    rfl
  · intro sig hLo hHi
    unfold wait_exit_code core.num.I32.saturating_add rust_primitives.arithmetic.saturating_add_i32
    have h128 : (128#i32 : Std.I32).val = 128 := by decide
    refine ⟨IScalar.saturating_add 128#i32 sig, rfl, ?_⟩
    change (BitVec.ofInt IScalarTy.I32.numBits
      (Max.max (IScalar.min IScalarTy.I32)
        (Min.min (IScalar.max IScalarTy.I32) ((128#i32 : Std.I32).val + sig.val)))).toInt = 128 + sig.val
    rw [i32_min_val, i32_max_val, h128]
    have hClamp : Max.max (-(2 ^ 31 : Int)) (Min.min (2 ^ 31 - 1 : Int) (128 + sig.val)) = 128 + sig.val := by
      omega
    rw [hClamp, BitVec.toInt_ofInt]
    simp only [IScalarTy.numBits]
    exact Int.bmod_eq_of_le (by omega) (by omega)

end BuriKernel.Verification.ProcessSignal
