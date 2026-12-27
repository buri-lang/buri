import BuriKernel.Verification.CliArgsSpec

/-!
# First-Principles Soundness Proofs for Buri's CLI Argument Policy Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.cli_args.*`), which is called directly by
`cli/src/commands/arguments.rs` and `cli/src/commands/mod.rs`:

1. `validate_build_mode_mutually_exclusive`: setting `Release` after `Debug`
   or `Debug` after `Release` always returns `Err ExclusiveDebugAndRelease`,
   while first-time and repeated same-mode transitions return `Ok`.
2. `allows_passthrough_only_run_or_test`: exact characterization of `--`
   passthrough (`allows_passthrough_args cmd = ok true ↔ cmd = Run ∨ cmd = Test`).
3. `validate_watch_mode_sound`: exact characterization of `--watch` validation
   and flag-conflict precedence over non-TTY refusal.
4. `validate_jobs_nonzero`: `validate_jobs n = ok true ↔ 0 < n.val`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.cli_args

namespace BuriKernel.Verification.CliArgs

private theorem ok_bool_inj {lhs rhs : Bool}
    (hEq : (ok lhs : RustM Bool) = ok rhs) :
    lhs = rhs := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-- **Build-Mode Mutual Exclusion Theorem**: setting `Release` after `Debug`
    or `Debug` after `Release` always returns `Err ExclusiveDebugAndRelease`;
    setting a mode from `None` or repeating the same mode succeeds. -/
theorem validate_build_mode_mutually_exclusive :
    (validate_build_mode (core.option.Option.Some BuildMode.Debug) BuildMode.Release =
      ok (core.result.Result.Err ModeConflict.ExclusiveDebugAndRelease)) ∧
    (validate_build_mode (core.option.Option.Some BuildMode.Release) BuildMode.Debug =
      ok (core.result.Result.Err ModeConflict.ExclusiveDebugAndRelease)) ∧
    (∀ m : BuildMode,
      validate_build_mode core.option.Option.None m = ok (core.result.Result.Ok m)) ∧
    (∀ m : BuildMode,
      validate_build_mode (core.option.Option.Some m) m = ok (core.result.Result.Ok m)) := by
  refine ⟨rfl, rfl, fun m => rfl, ?_⟩
  intro m
  cases m <;> rfl

/-- **Passthrough Characterization Theorem**: `allows_passthrough_args cmd = ok true`
    if and only if `cmd = CliCmd.Run ∨ cmd = CliCmd.Test`. -/
theorem allows_passthrough_only_run_or_test (cmd : CliCmd) :
    allows_passthrough_args cmd = ok true ↔ PassthroughAllowedSpec cmd := by
  cases cmd <;>
    simp [allows_passthrough_args, PassthroughAllowedSpec] <;>
    constructor <;>
    intro h <;>
    first
    | (have hF := ok_bool_inj h; cases hF)
    | cases h

/-- **Watch-Mode Precedence & Terminal Policy Theorem**: Hax-extracted
    `cli_args.validate_watch_mode` agrees exactly with `WatchModeSpec` on all
    64 boolean combinations. -/
theorem validate_watch_mode_sound
    (isWatch isRunCmd hasCoverage hasMutations hasForce isNonTty : Bool) :
    validate_watch_mode isWatch isRunCmd hasCoverage hasMutations hasForce isNonTty =
      ok (WatchModeSpec isWatch isRunCmd hasCoverage hasMutations hasForce isNonTty) := by
  cases isWatch <;> cases isRunCmd <;> cases hasCoverage <;>
    cases hasMutations <;> cases hasForce <;> cases isNonTty <;> rfl

/-- **Jobs Non-Zero Theorem**: `validate_jobs n = ok true ↔ 0 < n.val`. -/
theorem validate_jobs_nonzero (n : Std.Usize) :
    validate_jobs n = ok true ↔ 0 < n.val := by
  unfold validate_jobs
  have hGtIff : (n > 0#usize) ↔ 0 < n.val := by
    change (0#usize : Std.Usize).bv < n.bv ↔ 0 < n.bv.toNat
    rw [BitVec.lt_def]
    have h0 : (0#usize : Std.Usize).bv.toNat = 0 := by decide
    rw [h0]
  constructor
  · intro hOk
    have hTrue := ok_bool_inj hOk
    exact hGtIff.mp (of_decide_eq_true hTrue)
  · intro hPos
    rw [decide_eq_true (hGtIff.mpr hPos)]

end BuriKernel.Verification.CliArgs
