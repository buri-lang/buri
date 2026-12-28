import BuriKernel.Extraction

/-!
# Specifications for Buri's Build-Tool Depth Guard & Plain Anchor Scanner Kernel

Defines pure Lean 4 specifications for the Hax-extracted
`buri_kernel.build_guards` module called directly by
`cli/src/build/{tools,generators}.rs`:

- `PlainAnchorsSpanValid`: any byte length `len` returned by `plain_anchors`
  satisfies `1 ≤ len ≤ bytes.length` and `bytes[len - 1] = b']'` (`93`).
-/

open Aeneas

namespace BuriKernel.Verification.BuildGuards

/-- Specification for a non-empty plain-anchors slice prefix ending at `]`. -/
def PlainAnchorsSpanValid (bytes : List Std.U8) (len : Nat) : Prop :=
  1 ≤ len ∧
  len ≤ bytes.length ∧
  ∃ (hLast : len - 1 < bytes.length), bytes[len - 1]'hLast = 93#u8

end BuriKernel.Verification.BuildGuards
