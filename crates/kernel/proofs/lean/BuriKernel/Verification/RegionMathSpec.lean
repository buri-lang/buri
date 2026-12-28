import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Stencil Region Math Kernel

This file specifies the exact mathematical contracts for
`buri_kernel::region_math`, called directly by
`crates/stencil/src/compiler/backend/stencil/region.rs`:

1. `RawOffsetValid`: `raw < 2^40`, the exact domain of offsets that can be
   tagged into a pool handle (`1 << 40`) or zero-block handle (`1 << 41`).
2. `AlignUpPow2Spec`: checked power-of-two alignment on `usize` without
   overflow (`0 < align`, power-of-two `align`, `offset ≤ aligned`,
   `aligned % align = 0`, `aligned < offset + align`).
3. `RebaseOffsetSpec`: checked section offset rebasing (`rebased = base +
   offset` and `rebased ≤ total_len`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.region_math

namespace BuriKernel.Verification.RegionMath

/-- Exact domain of raw byte offsets representable in a tagged pool or zero
    handle: strictly below `2^40`. -/
def RawOffsetValid (raw : Std.U64) : Prop :=
  raw.val < 2 ^ 40

/-- Exact specification for a successful `region_math.align_up_pow2 offset
    align` result. -/
def AlignUpPow2Spec (offset align aligned : Std.Usize) : Prop :=
  0 < align.val ∧
  (align.bv &&& (align.bv - 1#System.Platform.numBits)) = 0#System.Platform.numBits ∧
  offset.val ≤ aligned.val ∧
  aligned.val % align.val = 0 ∧
  aligned.val < offset.val + align.val

/-- Exact specification for a successful `region_math.rebase_offset offset
    base total_len` result. -/
def RebaseOffsetSpec (offset base total_len rebased : Std.Usize) : Prop :=
  rebased.val = base.val + offset.val ∧
  rebased.val ≤ total_len.val

end BuriKernel.Verification.RegionMath
