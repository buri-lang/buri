import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's IPC Wire Codec & Validator Kernel

This file states the declarative specifications for `buri_kernel::ipc_wire`,
which is called directly by `cli/src/build/resident.rs` and
`cli/src/build/launcher.rs`:

1. `HasNoNulSpec`: no byte in a resident-linker field is `0x00` (NUL).
2. `ValidAskedHeaderSpec`: an `ASKED` request header carries a recognized
   command tag (`TAG_START` or `TAG_KILL`) and its 3-stream descriptor mask
   satisfies `fdMask ≤ 7`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.ipc_wire

namespace BuriKernel.Verification.IpcWire

/-- Exact specification of a NUL-free resident-linker wire field. -/
def HasNoNulSpec (bytes : List Std.U8) : Prop :=
  ∀ idx (hIn : idx < bytes.length), (bytes[idx]'hIn).val ≠ 0

/-- Exact specification of a validated launcher `ASKED` header and its
    accompanying 3-stream descriptor mask (`stdin`, `stdout`, `stderr`). -/
def ValidAskedHeaderSpec (header : AskedHeader) (fdMask : Std.U8) : Prop :=
  (header.tag = TAG_START ∨ header.tag = TAG_KILL) ∧ fdMask.val ≤ 7

end BuriKernel.Verification.IpcWire
