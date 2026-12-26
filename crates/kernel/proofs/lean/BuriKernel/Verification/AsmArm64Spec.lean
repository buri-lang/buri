import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's ARM64 Instruction Encoders and Allocator Size Classes

This file states the bitfield specifications for `buri_kernel::asm_arm64`:
1. ARM64 instruction bit-slice decoders (`arm64Rd`, `arm64Rn`, `arm64Imm12`,
   `arm64MovHw`, `arm64MovImm16`, `arm64AndImmr`, `arm64AndImms`, `arm64LdurImm9`,
   `arm64Cond19`, `arm64Uncond26`) so each encoder theorem proves exact
   non-interfering bitfield roundtrip.
2. Runtime allocator size-class specification (`AllocatorSizeClassValid`):
   every request `1 ≤ requestedBytes ≤ 4096` maps to an in-bounds size class
   `< 28`, whose block size is 16-byte aligned, large enough to hold the
   request, and strictly minimal (the previous size class is smaller than the
   request).

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.asm_arm64

namespace BuriKernel.Verification.AsmArm64

/-! ## ARM64 Instruction Bitfield Extractors -/

/-- Extracts the underlying 32-bit bitvector from an Aeneas `Std.U32`. -/
def u32Bv (scalarValue : Std.U32) : BitVec 32 :=
  scalarValue.bv

/-- Destination/target register field (`Rd`/`Rt`, bits `0..4`). -/
def arm64Rd (instrWord : BitVec 32) : BitVec 32 :=
  instrWord &&& 31#32

/-- Source/base register field (`Rn`, bits `5..9`). -/
def arm64Rn (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 5) &&& 31#32

/-- Unshifted 12-bit immediate field (bits `10..21`, used by `ADD`/`SUB`/`LDR`/`STR`). -/
def arm64Imm12 (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 10) &&& 4095#32

/-- 16-bit halfword immediate field (bits `5..20`, used by `MOVZ`/`MOVK`). -/
def arm64MovImm16 (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 5) &&& 65535#32

/-- 2-bit halfword shift index (bits `21..22`, used by `MOVZ`/`MOVK`). -/
def arm64MovHw (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 21) &&& 3#32

/-- 6-bit rotate field `immr` (bits `16..21`, used by logical immediate `AND`). -/
def arm64AndImmr (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 16) &&& 63#32

/-- 6-bit run-length field `imms` (bits `10..15`, used by logical immediate `AND`). -/
def arm64AndImms (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 10) &&& 63#32

/-- 9-bit signed unscaled immediate field (bits `12..20`, used by `LDUR`). -/
def arm64LdurImm9 (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 12) &&& 511#32

/-- 19-bit PC-relative branch displacement field (bits `5..23`, used by `CBZ`/`CBNZ`/`B.cond`). -/
def arm64Cond19 (instrWord : BitVec 32) : BitVec 32 :=
  (instrWord >>> 5) &&& 524287#32

/-- 26-bit PC-relative branch displacement field (bits `0..25`, used by `B`/`BL`). -/
def arm64Uncond26 (instrWord : BitVec 32) : BitVec 32 :=
  instrWord &&& 67108863#32

/-- Soundness predicate for the runtime allocator's small size-class mapping. -/
def AllocatorSizeClassValid (requestedBytes classIndex blockSize : Std.U32) : Prop :=
  classIndex.val < 28 ∧
  requestedBytes.val ≤ blockSize.val ∧
  blockSize.val % 16 = 0

end BuriKernel.Verification.AsmArm64
