import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Signal/PID Handoff State Machine

This file states the safety and exactly-once delivery specification for
`buri_kernel::process_signal`, which is called directly by
`cli/src/commands/run.rs::stopping` to coordinate async-signal-safe forwarding
across the race between `signal()` installation and child process `spawn()`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.process_signal

namespace BuriKernel.Verification.ProcessSignal

/-- Initial state before any child is spawned or any signal arrives. -/
def initialState : Std.I32 := 0#i32

end BuriKernel.Verification.ProcessSignal
