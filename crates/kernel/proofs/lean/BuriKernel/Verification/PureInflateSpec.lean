import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Runtime DEFLATE Inflate Cap Kernel

This file states the declarative specifications for `buri_kernel::pure_inflate`
(shared directly with `cli/runtime/image.rs` via `cli/runtime/pure_inflate.rs`):

1. `CanAppendWithinCapSpec`: `currentLen + addLen ≤ cap` in unbounded natural
   numbers (preventing both cap overshoot and `usize` wraparound).
2. `ValidLz77CopySpec`: `0 < dist`, `dist ≤ outLen`, and `outLen + length ≤ cap`
   in unbounded natural numbers (preventing out-of-bounds back-references and
   the 258-byte LZ77 cap overshoot).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.pure_inflate

namespace BuriKernel.Verification.PureInflate

/-- Unbounded natural-number cap invariant for appending `addLen` bytes to a
    buffer of length `currentLen` with cap `cap`. -/
def CanAppendWithinCapSpec (currentLen addLen cap : Nat) : Prop :=
  currentLen + addLen ≤ cap

/-- Unbounded natural-number validity invariant for an LZ77 back-reference copy
    of `length` bytes from `dist` bytes back into an output buffer of length
    `outLen` bounded by `cap`. -/
def ValidLz77CopySpec (outLen dist length cap : Nat) : Prop :=
  0 < dist ∧ dist ≤ outLen ∧ outLen + length ≤ cap

end BuriKernel.Verification.PureInflate
