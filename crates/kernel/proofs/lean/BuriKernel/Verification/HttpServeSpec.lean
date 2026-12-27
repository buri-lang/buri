import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Local HTTP Server Kernel

This file states the path-sanitization security specification for
`buri_kernel::http_serve`, which is called directly by
`cli/src/commands/serve.rs`.

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.http_serve

namespace BuriKernel.Verification.HttpServe

/-- Whether `byteVal` is a forbidden raw path byte:
    - `0` (`\0`, NUL)
    - `92` (`\`, backslash)
    - `58` (`:`, colon / Windows drive separator). -/
def IsForbiddenPathByte (byteVal : Nat) : Prop :=
  byteVal = 0 ∨ byteVal = 92 ∨ byteVal = 58

/-- Every byte in `bytes` avoids NUL, backslash, and colon. -/
def NoForbiddenPathBytes (bytes : List Std.U8) : Prop :=
  ∀ pos (hIn : pos < bytes.length), ¬ IsForbiddenPathByte (bytes[pos]'hIn).val

/-- Whether `bytes` contains a `/`-delimited `..` directory-traversal segment. -/
def HasDotDotSegment (bytes : List Std.U8) : Prop :=
  ∃ i, ∃ (h1 : i + 1 < bytes.length),
    (bytes[i]'(by omega)).val = 46 ∧
    (bytes[i + 1]'h1).val = 46 ∧
    (i = 0 ∨ ∃ (hPrev : i - 1 < bytes.length), (bytes[i - 1]'hPrev).val = 47) ∧
    (i + 2 = bytes.length ∨ ∃ (hNext : i + 2 < bytes.length), (bytes[i + 2]'hNext).val = 47)

/-- A decoded HTTP serve path is safe iff it contains no forbidden byte
    (`\0`, `\`, `:`) and no `/`-delimited `..` traversal segment. -/
def SafeDecodedPathSpec (bytes : List Std.U8) : Prop :=
  NoForbiddenPathBytes bytes ∧ ¬ HasDotDotSegment bytes

end BuriKernel.Verification.HttpServe
