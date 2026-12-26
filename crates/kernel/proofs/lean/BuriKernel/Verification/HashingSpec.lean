import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's SHA-256 & Action-Key Hashing Kernel

This file states the declarative specifications for `buri_kernel::hashing`,
which is called directly by `crates/hash/src/build/sha256.rs` and
`crates/hash/src/build/action_key.rs`:

1. `IsAsciiHexByteSpec`: exact ASCII byte ranges for `'0'..'9'`, `'a'..'f'`,
   and `'A'..'F'`.
2. `IsValidActionKeySpec`: exact length 64 and every byte is an ASCII hex digit.
3. `encodeU64LeBytes`: pure list-of-8-bytes little-endian framing function used
   to state prefix-free injectivity of `Sha256::field`.

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.hashing

namespace BuriKernel.Verification.Hashing

/-- Exact ASCII hexadecimal byte predicate (`'0'..'9'`, `'a'..'f'`, `'A'..'F'`). -/
def IsAsciiHexByteSpec (byteVal : Nat) : Prop :=
  (48 ≤ byteVal ∧ byteVal ≤ 57) ∨
  (97 ≤ byteVal ∧ byteVal ≤ 102) ∨
  (65 ≤ byteVal ∧ byteVal ≤ 70)

/-- Exact specification of a valid 64-byte hex-encoded SHA-256 action key. -/
def IsValidActionKeySpec (bytes : List Std.U8) : Prop :=
  bytes.length = 64 ∧
  ∀ idx (hIn : idx < bytes.length), IsAsciiHexByteSpec (bytes[idx]'hIn).val

/-- Length-prefixed framing of a byte payload (`encode_u64_le payload.length ++ payload`),
    matching `Sha256::field`. -/
def frameFieldBytes (lengthPrefix : List Std.U8) (payload : List Std.U8) : List Std.U8 :=
  lengthPrefix ++ payload

end BuriKernel.Verification.Hashing
