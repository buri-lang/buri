import BuriKernel.Extraction

/-!
# Formal Specifications for Buri's CLI Argument Policy Kernel

Mathematical specifications for the Hax-extracted production functions in
`buri_kernel.cli_args.*`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.cli_args

namespace BuriKernel.Verification.CliArgs

/-- Exact specification of which CLI commands accept `--` passthrough args. -/
def PassthroughAllowedSpec (cmd : CliCmd) : Prop :=
  cmd = CliCmd.Run ∨ cmd = CliCmd.Test

/-- Exact specification of `--watch` refusal precedence. -/
def WatchModeSpec
    (isWatch isRunCmd hasCoverage hasMutations hasForce isNonTty : Bool) :
    core.result.Result Unit WatchRefusal :=
  if !isWatch then
    core.result.Result.Ok ()
  else if hasCoverage then
    core.result.Result.Err WatchRefusal.ExclusiveWithCoverage
  else if hasMutations then
    core.result.Result.Err WatchRefusal.ExclusiveWithMutations
  else if hasForce then
    core.result.Result.Err WatchRefusal.ExclusiveWithForce
  else if !isRunCmd && isNonTty then
    core.result.Result.Err WatchRefusal.NeedsTerminal
  else
    core.result.Result.Ok ()

end BuriKernel.Verification.CliArgs
