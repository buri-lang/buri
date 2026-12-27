import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's ELF64 Linker Math Kernel

This file specifies the exact mathematical contracts for `buri_kernel::elf64`:
1. `SignedFitsInBits`: two's-complement signed integer range
   `-2^(bits - 1) ≤ v < 2^(bits - 1)` for `1 ≤ bits ≤ 64`, `False` for `bits = 0`,
   and `True` for `bits ≥ 64`.
2. `UnsignedFitsInBits`: unsigned integer range `v < 2^bits` for `1 ≤ bits ≤ 64`,
   `False` for `bits = 0`, and `True` for `bits ≥ 64`.
3. `Elf64AlignUpSpec`: checked power-of-two alignment without overflow.
4. `arm64AdrpImm21`: extracts the 21-bit signed immediate `(immhi << 2) | immlo`
   from an ARM64 `ADR`/`ADRP` instruction word.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.elf64

namespace BuriKernel.Verification.Elf64

/-- Exact mathematical specification of signed `bits`-bit two's-complement fit
    for a 64-bit signed integer `v`. -/
def SignedFitsInBits (v : Std.I64) (bits : Std.U32) : Prop :=
  if bits.val = 0 then False
  else if bits.val ≥ 64 then True
  else -(2 ^ (bits.val - 1) : Int) ≤ v.val ∧ v.val < (2 ^ (bits.val - 1) : Int)

/-- Exact mathematical specification of unsigned `bits`-bit fit for a 64-bit
    unsigned integer `v`. -/
def UnsignedFitsInBits (v : Std.U64) (bits : Std.U32) : Prop :=
  if bits.val = 0 then False
  else if bits.val ≥ 64 then True
  else v.val < 2 ^ bits.val

/-- Exact specification for a successful `elf64.align_up value align` result. -/
def Elf64AlignUpSpec (value align aligned : Std.U64) : Prop :=
  0 < align.val ∧
  (align.bv &&& (align.bv - 1#64)) = 0#64 ∧
  value.val ≤ aligned.val ∧
  aligned.val % align.val = 0 ∧
  aligned.val < value.val + align.val

/-- Extracts the 21-bit immediate `(immhi << 2) | immlo` from an ARM64
    `ADR`/`ADRP` instruction word. -/
def arm64AdrpImm21 (insnWord : BitVec 32) : BitVec 21 :=
  let immlo : BitVec 21 := ((insnWord >>> 29) &&& 3#32).truncate 21
  let immhi : BitVec 21 := ((insnWord >>> 5) &&& 0x7ffff#32).truncate 21
  (immhi <<< 2) ||| immlo

end BuriKernel.Verification.Elf64
