import BuriKernel.Extraction

/-!
# Specifications for Buri's BAM2 CSR Archive-Index Kernel

Defines pure Lean 4 specifications for the Hax-extracted `buri_kernel.archive_index`
module called directly by `cli/src/build/members.rs`:

- `ValidCsrHeads`: a non-empty CSR offset table starts at `0`, is monotonically
  non-decreasing, and ends at or below `edgeCount`.
- `Bam2SpanInBounds`: a checked BAM2 section span `(startPos, endPos)` equals
  `(offset, offset + count * elemSize)` with `startPos ≤ endPos ≤ totalLen`.
-/

open Aeneas

namespace BuriKernel.Verification.ArchiveIndex

/-- Specification of a valid CSR offset table `heads` for an edge table of
    length `edgeCount`. -/
def ValidCsrHeads (heads : List Std.U32) (edgeCount : Nat) : Prop :=
  ∃ (hNonEmpty : 0 < heads.length),
    (heads[0]'hNonEmpty).val = 0 ∧
    (∀ i (hNext : i + 1 < heads.length),
      (heads[i]'(Nat.lt_of_succ_lt hNext)).val ≤ (heads[i + 1]'hNext).val) ∧
    (heads[heads.length - 1]'(Nat.sub_lt hNonEmpty (by decide))).val ≤ edgeCount

/-- Specification of an overflow-free BAM2 section span `(startPos, endPos)`
    within a buffer of length `totalLen`. -/
def Bam2SpanInBounds (offset count elemSize totalLen startPos endPos : Nat) : Prop :=
  startPos = offset ∧
  endPos = offset + count * elemSize ∧
  startPos ≤ endPos ∧
  endPos ≤ totalLen

end BuriKernel.Verification.ArchiveIndex
