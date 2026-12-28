import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Stencil Bitfield Patchers

This file states the bitfield decoders for `buri_kernel::stencil_patch`:
1. ARM64 scaled `imm12` (`patchImm12`), unscaled `ldur`/`stur` `imm9`
   (`patchImm9`), `MOVZ`/`MOVK` `imm16` (`patchMovImm16`), and `Rd` (`patchRd`).
2. x86-64 7-byte immediate rewrite decoders (`decodePatchedX86Imm64`) recovering
   the 4-bit destination register and 32-bit immediate from the 7 patched bytes.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.stencil_patch

namespace BuriKernel.Verification.StencilPatch

/-! ## ARM64 Patcher Bitfield Decoders -/

/-- Destination/target register field `Rd`/`Rt` (bits `0..4`). -/
def patchRd (word : BitVec 32) : BitVec 32 :=
  word &&& 31#32

/-- 12-bit unsigned scaled immediate field `imm12` (bits `10..21`). -/
def patchImm12 (word : BitVec 32) : BitVec 32 :=
  (word >>> 10) &&& 4095#32

/-- 9-bit unscaled `ldur`/`stur` immediate field `imm9` (bits `12..20`). -/
def patchImm9 (word : BitVec 32) : BitVec 32 :=
  (word >>> 12) &&& 511#32

/-- 16-bit immediate field of `MOVZ`/`MOVK` (bits `5..20`). -/
def patchMovImm16 (word : BitVec 32) : BitVec 32 :=
  (word >>> 5) &&& 65535#32

/-! ## x86-64 Patched `imm32` Decoder -/

/-- Decodes 4 little-endian bytes into a 32-bit unsigned immediate. -/
def decodeLeU32 (b0 b1 b2 b3 : BitVec 8) : BitVec 32 :=
  b0.zeroExtend 32 |||
  (b1.zeroExtend 32 <<< 8) |||
  (b2.zeroExtend 32 <<< 16) |||
  (b3.zeroExtend 32 <<< 24)

end BuriKernel.Verification.StencilPatch
