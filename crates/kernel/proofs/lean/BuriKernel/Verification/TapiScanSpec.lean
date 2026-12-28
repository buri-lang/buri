import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's TAPI/libSystem Scanner Kernel

This file states the security and bounds specifications for
`buri_kernel::tapi_scan`, called directly by `cli/src/build/libsystem.rs`:
1. `SafeTbdSingleQuotedSymbol`: a symbol byte slice is non-empty and contains
   none of `'` (`0x27`), `\r` (`0x0d`), `\n` (`0x0a`), or `\0` (`0x00`), so
   interpolating `'{sym}'` into a YAML/TAPI `.tbd` flow list cannot break out
   of the single-quoted scalar or inject YAML syntax.
2. `step_bracket_depth`: saturating non-underflowing bracket depth for `[`
   (`0x5b`) and `]` (`0x5d`).
3. `ArMemberSpanValid`: checked BSD `ar` / FAT slice bounds (`pos + size ≤ fileLen`)
   and 2-byte even-aligned next-member offset (`(nextPos - pos) % 2 = 0`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc

namespace BuriKernel.Verification.TapiScan

/-- Bytes forbidden inside a YAML/TAPI single-quoted flow-list scalar:
    `'` (`39`), `\r` (`13`), `\n` (`10`), and `\0` (`0`). -/
def IsForbiddenTbdByte (b : Std.U8) : Prop :=
  b.val = 39 ∨ b.val = 13 ∨ b.val = 10 ∨ b.val = 0

/-- A byte slice is safe to emit inside `'...'` in a YAML/TAPI `.tbd` flow list
    iff it is non-empty and contains no forbidden breakout byte. -/
def SafeTbdSingleQuotedSymbol (bytes : Slice Std.U8) : Prop :=
  0 < bytes.val.length ∧
  ∀ i (hi : i < bytes.val.length), ¬ IsForbiddenTbdByte (bytes.val[i]'hi)

/-- Validated BSD `ar` member / FAT slice span `(spanEnd, nextPos)` within a
    buffer of length `fileLen`, with 2-byte even alignment progress. -/
def ArMemberSpanValid (pos size fileLen spanEnd nextPos : Std.Usize) : Prop :=
  spanEnd.val = pos.val + size.val ∧
  pos.val ≤ spanEnd.val ∧
  spanEnd.val ≤ fileLen.val ∧
  nextPos.val = spanEnd.val + size.val % 2 ∧
  spanEnd.val ≤ nextPos.val ∧
  (nextPos.val - pos.val) % 2 = 0

end BuriKernel.Verification.TapiScan
