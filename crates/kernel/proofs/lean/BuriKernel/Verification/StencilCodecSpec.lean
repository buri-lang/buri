import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Stencil Codec Kernel

This file states the cursor-bounds, `imm12` fit-predicate, and linear-probe
wraparound specifications for `buri_kernel::stencil_codec`, called directly by
`crates/stencil/src/compiler/backend/stencil/library.rs`:

1. `CursorTakeSpanValid`: any `(start, next)` returned by `cursor_take_span`
   satisfies `start = pos`, `next = pos + n`, `next ≤ len`, and strict forward
   progress (`pos < next`) whenever `n > 0`.
2. `FitTakesSpec`: exact alignment and range encodability specification for a
   stencil `imm12` hole (`value < unscaled ∨ ((value &&& align) = 0 ∧ value < below)`).
3. `ProbeNextValid`: linear probe advancement stays strictly within a
   power-of-two table (`next < cap` when `mask = cap - 1` and `cap = 2^k > 0`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.stencil_codec

namespace BuriKernel.Verification.StencilCodec

/-- Exact in-bounds and forward-progress invariant for byte-slice cursor reads. -/
def CursorTakeSpanValid (pos n len start next : Std.Usize) : Prop :=
  start = pos ∧
  next.val = pos.val + n.val ∧
  next.val ≤ len.val ∧
  (0 < n.val → pos.val < next.val)

/-- Exact encodability specification for a stencil `imm12` hole with alignment
    mask `align`, scaled upper bound `below`, and optional unscaled `ldur`/`stur`
    upper bound `unscaled`. -/
def FitTakesSpec (align below unscaled value : Std.U64) : Prop :=
  value.val < unscaled.val ∨
  ((value.bv &&& align.bv) = 0#64 ∧ value.val < below.val)

/-- Exact power-of-two table bounds invariant for linear probing. -/
def ProbeNextValid (cap : Nat) (next : Std.Usize) : Prop :=
  next.val < cap

end BuriKernel.Verification.StencilCodec
