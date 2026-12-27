import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's LSP Framing & Lifecycle Kernel

This file states the content-length combination and LSP 3.17 lifecycle
state-machine specifications for `buri_kernel::lsp_framing`, which is called
directly by `cli/src/language_server/{mod.rs, state.rs}`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.lsp_framing

namespace BuriKernel.Verification.LspFraming

/-- Specification for `combine_content_length`: an accepted length equals
    `next`, does not exceed `maxBytes`, and agrees with any prior `prev`
    `Content-Length` header in the same message. -/
def CombineContentLengthSpec
    (prev : core.option.Option Std.Usize)
    (next maxBytes len : Std.Usize) : Prop :=
  len = next ∧
  len.val ≤ maxBytes.val ∧
  (∀ prevLen, prev = core.option.Option.Some prevLen → prevLen = len)

/-- `Lifecycle.Exited orderly` is an absorbing state under all three protocol
    transitions (`initialize`, `shutdown`, and `exit`). -/
def LifecycleExitedAbsorbing (orderly : Bool) : Prop :=
  Lifecycle.initialize (Lifecycle.Exited orderly) =
    RustM.ok (core.result.Result.Err LifecycleError.AlreadyInitialized, Lifecycle.Exited orderly) ∧
  Lifecycle.shutdown (Lifecycle.Exited orderly) =
    RustM.ok (core.result.Result.Err LifecycleError.AlreadyShuttingDown, Lifecycle.Exited orderly) ∧
  Lifecycle.exit (Lifecycle.Exited orderly) =
    RustM.ok (Lifecycle.Exited orderly)

end BuriKernel.Verification.LspFraming
