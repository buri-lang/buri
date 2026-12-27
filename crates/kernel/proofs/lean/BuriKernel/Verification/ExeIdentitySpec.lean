import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Executable-Identity Parser Kernel

This file states the declarative specifications for `buri_kernel::exe_identity`,
which is called directly by `cli/src/build/exe_identity.rs`:

1. `SpanInBounds`: any `(start, len)` span returned by a slice parser lies
   strictly within the input byte slice (`start + len ≤ bytes.length`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.exe_identity

namespace BuriKernel.Verification.ExeIdentity

/-- Exact in-bounds span invariant for zero-allocation slice parsers. -/
def SpanInBounds (bytes : List Std.U8) (start len : Std.Usize) : Prop :=
  start.val + len.val ≤ bytes.length

end BuriKernel.Verification.ExeIdentity
