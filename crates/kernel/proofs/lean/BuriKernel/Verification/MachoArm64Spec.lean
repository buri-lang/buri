import BuriKernel.Extraction
import BuriKernel.Verification.Elf64Spec

/-!
# First-Principles Specification for Buri's ARM64 Mach-O Linker Kernel

This file states the bitfield and range specifications for
`buri_kernel::macho_arm64`:
1. `StubEncodingValid`: exact decoding of the 3-word `ADRP X16 + LDR X16 + BR X16`
   stub, requiring 8-byte slot alignment, signed 21-bit `±4 GiB` page-delta
   bounds `[-2^20, 2^20 - 1]`, exact `ADRP` immediate recovery, exact scaled
   `LDR` 12-bit offset recovery, and exact `BR X16`.
2. `pageOffsetScale`: exact access-width shift (`0..4`) for an ARM64 `ADD` or
   unsigned-offset `LDR`/`STR` instruction.
3. `ChainedBind64Valid`: exact bitfield layout of a `DYLD_CHAINED_PTR_64_OFFSET`
   bind word (bit 63 = 1, bits 31..24 = addend, bits 23..0 = ordinal, rest 0).
4. `ChainedRebase64Valid`: exact bitfield layout of a `DYLD_CHAINED_PTR_64_OFFSET`
   rebase word (bit 63 = 0, target offset < 2^36).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.macho_arm64
open BuriKernel.Verification.Elf64

namespace BuriKernel.Verification.MachoArm64

/-- Unshifted 12-bit immediate field (bits `10..21`, used by `ADD`/`LDR`/`STR`). -/
def arm64Imm12 (insnWord : BitVec 32) : BitVec 32 :=
  (insnWord >>> 10) &&& 0xfff#32

/-- Exact specification of a 3-instruction ARM64 Mach-O import stub
    `ADRP X16, #pages; LDR X16, [X16, #(slot & 0xfff)]; BR X16`. -/
def StubEncodingValid (stubAddr slotAddr : Std.U64) (w0 w1 w2 : Std.U32) : Prop :=
  let pageDelta : Int := (slotAddr.val / 4096 : Int) - (stubAddr.val / 4096 : Int)
  slotAddr.val % 8 = 0 ∧
  -(2 ^ 20 : Int) ≤ pageDelta ∧ pageDelta < (2 ^ 20 : Int) ∧
  (w0.bv &&& 0x9f00001f#32) = 0x90000010#32 ∧
  (BitVec.signExtend 64 (arm64AdrpImm21 w0.bv)).toInt = pageDelta ∧
  (w1.bv &&& 0xffc003ff#32) = 0xf9400210#32 ∧
  (arm64Imm12 w1.bv).toNat * 8 = slotAddr.val % 4096 ∧
  w2.bv = 0xd61f0200#32

/-- Access-width shift (`0..4`) for an ARM64 `ADD` or unsigned-offset
    `LDR`/`STR` instruction. -/
def pageOffsetScale (insnWord : BitVec 32) : Nat :=
  if (insnWord &&& 0x3b000000#32) = 0x39000000#32 then
    if (insnWord &&& 0x04800000#32) = 0x04800000#32 then 4
    else (insnWord >>> 30).toNat
  else 0

/-- Exact bitfield specification of a `DYLD_CHAINED_PTR_64_OFFSET` bind word. -/
def ChainedBind64Valid (ordinal : Std.U32) (addend : Std.I64) (word : Std.U64) : Prop :=
  0 ≤ addend.val ∧ addend.val ≤ 255 ∧ ordinal.val < 2 ^ 24 ∧
  (word.bv >>> 63) = 1#64 ∧
  ((word.bv >>> 32) &&& 0x7fffffff#64) = 0#64 ∧
  ((word.bv >>> 24) &&& 0xff#64).toNat = addend.val.toNat ∧
  (word.bv &&& 0xffffff#64).toNat = ordinal.val

/-- Exact bitfield specification of a `DYLD_CHAINED_PTR_64_OFFSET` rebase word. -/
def ChainedRebase64Valid (targetOffset word : Std.U64) : Prop :=
  targetOffset.val < 2 ^ 36 ∧
  word = targetOffset ∧
  (word.bv >>> 63) = 0#64

end BuriKernel.Verification.MachoArm64
