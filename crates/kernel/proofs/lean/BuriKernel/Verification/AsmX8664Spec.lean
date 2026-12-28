import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's x86-64 & Checked ARM64 Encoders

This file defines bitfield decoders for `buri_kernel::asm_x86_64`:
1. x86-64 `REX` + `ModRM` decoders (`x86RexPrefix`, `x86RexW`, `x86RexR`,
   `x86RexX`, `x86RexB`, `x86ModrmMod`, `x86DecodeReg4`, `x86DecodeRm4`)
   recovering full 4-bit register numbers `0..15` (`RAX..R15`).
2. Signed 32-bit little-endian displacement decoder (`decodeLeI32ToI64`).
3. ARM64 signed 26-bit `BL` and 19-bit `CBZ`/`CBNZ` displacement decoders
   (`arm64BlImm26Bytes`, `arm64CbzImm19Bytes`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.asm_x86_64

namespace BuriKernel.Verification.AsmX8664

/-! ## x86-64 REX & ModRM Bitfield Decoders -/

/-- Upper nibble of a `REX` byte (must equal `0x40`). -/
def x86RexPrefix (rex : BitVec 8) : BitVec 8 :=
  rex &&& 0xf0#8

/-- `REX.W` bit (bit 3, 64-bit operand size). -/
def x86RexW (rex : BitVec 8) : Bool :=
  (rex &&& 0x08#8) != 0#8

/-- `REX.X` bit (bit 1, SIB index extension). -/
def x86RexX (rex : BitVec 8) : BitVec 8 :=
  (rex >>> 1) &&& 1#8

/-- `ModRM.mod` field (bits `6..7`; `0xc0` is register-direct `mod = 11`). -/
def x86ModrmMod (modrm : BitVec 8) : BitVec 8 :=
  modrm &&& 0xc0#8

/-- Full 4-bit `reg` operand recovered from `REX.R` (bit 2) and `ModRM.reg` (bits `3..5`). -/
def x86DecodeReg4 (rex modrm : BitVec 8) : BitVec 8 :=
  (((rex >>> 2) &&& 1#8) <<< 3) ||| ((modrm >>> 3) &&& 7#8)

/-- Full 4-bit `rm` operand recovered from `REX.B` (bit 0) and `ModRM.rm` (bits `0..2`). -/
def x86DecodeRm4 (rex modrm : BitVec 8) : BitVec 8 :=
  ((rex &&& 1#8) <<< 3) ||| (modrm &&& 7#8)

/-! ## x86-64 `rel32` Little-Endian Decoder -/

/-- Decodes 4 little-endian bytes as a sign-extended 64-bit signed displacement. -/
def decodeLeI32ToI64 (b0 b1 b2 b3 : BitVec 8) : BitVec 64 :=
  let u32 : BitVec 32 :=
    b0.zeroExtend 32 |||
    (b1.zeroExtend 32 <<< 8) |||
    (b2.zeroExtend 32 <<< 16) |||
    (b3.zeroExtend 32 <<< 24)
  u32.signExtend 64

/-! ## ARM64 `BL` and `CBZ`/`CBNZ` Displacement Decoders -/

/-- Decodes the signed 26-bit word displacement of an ARM64 `B`/`BL` word into
    a signed 64-bit byte displacement (`signExtend(imm26) * 4`). -/
def arm64BlImm26Bytes (word : BitVec 32) : BitVec 64 :=
  let imm26 : BitVec 26 := (word &&& 0x03ff_ffff#32).truncate 26
  imm26.signExtend 64 <<< 2

/-- Decodes the signed 19-bit word displacement of an ARM64 `CBZ`/`CBNZ` word
    into a signed 64-bit byte displacement (`signExtend(imm19) * 4`). -/
def arm64CbzImm19Bytes (word : BitVec 32) : BitVec 64 :=
  let imm19 : BitVec 19 := ((word >>> 5) &&& 0x7_ffff#32).truncate 19
  imm19.signExtend 64 <<< 2

end BuriKernel.Verification.AsmX8664
