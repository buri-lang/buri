import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's LEB128 Varint & ZigZag Codec Kernel

This file states the canonical LEB128 framing specification for
`buri_kernel::codecs`, which is called directly by
`crates/middle/src/compiler/middle/ir/packed.rs` (`Writer::n` and `Reader::n`).

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.codecs

namespace BuriKernel.Verification.Codecs

/-- Canonical unsigned LEB128 encoding of a natural number `n` into a list of
    7-bit little-endian chunks (high bit set on every byte except the last). -/
def leb128BytesPure (remaining : Nat) (fuel : Nat) : List Std.U8 :=
  match fuel with
  | 0 => [UScalar.ofNatCore (remaining % 128) (by simp [UScalar.max, UScalarTy.numBits]; omega)]
  | prevFuel + 1 =>
    if remaining < 128 then
      [UScalar.ofNatCore (remaining % 128) (by simp [UScalar.max, UScalarTy.numBits]; omega)]
    else
      UScalar.ofNatCore ((remaining % 128) + 128) (by simp [UScalar.max, UScalarTy.numBits]; omega) ::
        leb128BytesPure (remaining / 128) prevFuel

end BuriKernel.Verification.Codecs
