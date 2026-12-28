import BuriKernel.Extraction
import BuriKernel.Verification.Elf64Spec

/-!
# First-Principles Specification for Buri's ARM64 Build-Image Linker Kernel

This file states the bitfield, range, and dead-strip hole invariants for
`buri_kernel::build_image`, called directly by `cli/src/build/image.rs`:
1. `Branch26EncodingValid`: exact decoding of an ARM64 26-bit PC-relative
   branch (`B`/`BL`), requiring 4-byte alignment, signed `±128 MiB` range
   `[-2^27, 2^27 - 4]`, preservation of the top 6 opcode bits, and exact
   byte-displacement recovery.
2. `Page21EncodingValid`: exact decoding of an ARM64 `ADRP` instruction,
   requiring signed 21-bit `±4 GiB` page-delta bounds `[-2^20, 2^20 - 1]`,
   preservation of opcode and destination register (`word & 0x9f00_001f`), and
   exact signed 21-bit page-delta recovery.
3. `StripHolesValid`: sorted, pairwise-disjoint, non-empty half-open holes
   `[start, end)` all lying within `0..section_len`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open BuriKernel.Verification.Elf64

namespace BuriKernel.Verification.BuildImage

/-- Low 26-bit signed word displacement field of an ARM64 `B`/`BL` instruction. -/
def arm64Branch26Imm (word : BitVec 32) : BitVec 26 :=
  word.truncate 26

/-- Exact specification of an ARM64 26-bit PC-relative branch encoding. -/
def Branch26EncodingValid (opcode : Std.U32) (deltaBytes : Std.I64) (encoded : Std.U32) : Prop :=
  deltaBytes.val % 4 = 0 ∧
  -(2 ^ 27 : Int) ≤ deltaBytes.val ∧ deltaBytes.val < (2 ^ 27 : Int) ∧
  (encoded.bv &&& 0xfc000000#32) = (opcode.bv &&& 0xfc000000#32) ∧
  (BitVec.signExtend 64 (arm64Branch26Imm encoded.bv)).toInt * 4 = deltaBytes.val

/-- Exact specification of an ARM64 `ADRP` page-relative encoding. -/
def Page21EncodingValid (word : Std.U32) (pc target : Std.U64) (encoded : Std.U32) : Prop :=
  let pageDelta : Int := (target.val / 4096 : Int) - (pc.val / 4096 : Int)
  (-(2 ^ 20 : Int) ≤ pageDelta) ∧ pageDelta < (2 ^ 20 : Int) ∧
  (encoded.bv &&& 0x9f00001f#32) = (word.bv &&& 0x9f00001f#32) ∧
  (BitVec.signExtend 64 (arm64AdrpImm21 encoded.bv)).toInt = pageDelta

/-- Sorted, pairwise-disjoint, non-empty half-open holes `[start, end)` within
    `0..sectionLen`. -/
def StripHolesValid (holes : Slice (Std.U64 × Std.U64)) (sectionLen : Std.U64) : Prop :=
  (∀ i (hi : i < holes.val.length),
    (holes.val[i]'hi).1.val < (holes.val[i]'hi).2.val ∧
    (holes.val[i]'hi).2.val ≤ sectionLen.val) ∧
  (∀ i j (hi : i < holes.val.length) (hj : j < holes.val.length),
    i < j → (holes.val[i]'hi).2.val ≤ (holes.val[j]'hj).1.val)

end BuriKernel.Verification.BuildImage
