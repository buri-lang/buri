import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Runtime HTTP Framing & Header Kernel

This file states the declarative specifications for `buri_kernel::pure_http`
(shared directly with `cli/runtime/{net,http}.rs` via `cli/runtime/pure_http.rs`):

1. `asciiLowerNat`: ASCII uppercase-to-lowercase byte mapping.
2. `EqIgnoreAsciiCaseSpec`: exact ASCII case-insensitive byte-list equality.
3. `IsForbiddenResponseHeaderSpec`: case-insensitive match against
   `content-length`, `connection`, or `transfer-encoding`.
4. `IsSafeHeaderBytesSpec`: no byte is CR (`13`), LF (`10`), or NUL (`0`).
5. `VerifyChunkCrlfSpec`: `pos + 1 < data.length`, `data[pos] = 13`, and
   `data[pos + 1] = 10`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.pure_http

namespace BuriKernel.Verification.PureHttp

/-- Pure natural-number ASCII lowercasing (`'A'..'Z'` mapped by `+ 32`). -/
def asciiLowerNat (byteVal : Nat) : Nat :=
  if 65 ≤ byteVal ∧ byteVal ≤ 90 then byteVal + 32 else byteVal

/-- Exact ASCII case-insensitive equality between two byte lists. -/
def EqIgnoreAsciiCaseSpec (left right : List Std.U8) : Prop :=
  left.length = right.length ∧
  ∀ idx (hL : idx < left.length) (hR : idx < right.length),
    asciiLowerNat (left[idx]'hL).val = asciiLowerNat (right[idx]'hR).val

/-- Canonical lowercase ASCII bytes of `"content-length"`. -/
def contentLengthBytes : List Std.U8 :=
  [99#u8, 111#u8, 110#u8, 116#u8, 101#u8, 110#u8, 116#u8, 45#u8, 108#u8,
   101#u8, 110#u8, 103#u8, 116#u8, 104#u8]

/-- Canonical lowercase ASCII bytes of `"connection"`. -/
def connectionBytes : List Std.U8 :=
  [99#u8, 111#u8, 110#u8, 110#u8, 101#u8, 99#u8, 116#u8, 105#u8, 111#u8, 110#u8]

/-- Canonical lowercase ASCII bytes of `"transfer-encoding"`. -/
def transferEncodingBytes : List Std.U8 :=
  [116#u8, 114#u8, 97#u8, 110#u8, 115#u8, 102#u8, 101#u8, 114#u8, 45#u8,
   101#u8, 110#u8, 99#u8, 111#u8, 100#u8, 105#u8, 110#u8, 103#u8]

/-- Exact specification of transport-owned response headers that must be stripped
    regardless of ASCII casing. -/
def IsForbiddenResponseHeaderSpec (headerName : List Std.U8) : Prop :=
  EqIgnoreAsciiCaseSpec headerName contentLengthBytes ∨
  EqIgnoreAsciiCaseSpec headerName connectionBytes ∨
  EqIgnoreAsciiCaseSpec headerName transferEncodingBytes

/-- Single-byte HTTP/1.1 header safety predicate (forbids CR, LF, NUL). -/
def IsSafeHeaderByteSpec (byteVal : Nat) : Prop :=
  byteVal ≠ 13 ∧ byteVal ≠ 10 ∧ byteVal ≠ 0

/-- Whole-slice HTTP/1.1 header safety predicate. -/
def IsSafeHeaderBytesSpec (bytes : List Std.U8) : Prop :=
  ∀ idx (hIn : idx < bytes.length), IsSafeHeaderByteSpec (bytes[idx]'hIn).val

/-- Exact specification of a `\r\n` chunk terminator immediately at offset `pos`. -/
def VerifyChunkCrlfSpec (data : List Std.U8) (pos : Nat) : Prop :=
  ∃ (h0 : pos < data.length) (h1 : pos + 1 < data.length),
    (data[pos]'h0).val = 13 ∧ (data[pos + 1]'h1).val = 10

end BuriKernel.Verification.PureHttp
