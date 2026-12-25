import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's JS Identifier Mangler Kernel

This file states the declarative ASCII JS identifier specification for
`buri_kernel::js_mangle`, which is called directly by
`crates/js/src/compiler/backend/js/javascript.rs`.

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.js_mangle

namespace BuriKernel.Verification.JsMangle

/-- Whether `byteVal` is a valid ASCII JavaScript identifier start character
    (`a-z`, `A-Z`, `_`, or `$`). -/
def IsJsIdentStartByte (byteVal : Nat) : Prop :=
  (97 ≤ byteVal ∧ byteVal ≤ 122) ∨
  (65 ≤ byteVal ∧ byteVal ≤ 90) ∨
  byteVal = 95 ∨
  byteVal = 36

/-- Whether `byteVal` is an ASCII decimal digit (`0-9`), valid in identifier
    continuation positions only. -/
def IsJsIdentDigitByte (byteVal : Nat) : Prop :=
  48 ≤ byteVal ∧ byteVal ≤ 57

/-- Exact byte-classification specification matching `ident_byte`. -/
def IdentByteSpec (byteVal : Nat) (classCode : Nat) : Prop :=
  (classCode = 2 ∧ IsJsIdentStartByte byteVal) ∨
  (classCode = 1 ∧ IsJsIdentDigitByte byteVal) ∨
  (classCode = 0 ∧ ¬ IsJsIdentStartByte byteVal ∧ ¬ IsJsIdentDigitByte byteVal)

/-- Whether a byte list forms a syntactically valid non-empty ASCII JS
    identifier (starts with `IsJsIdentStartByte` and continues with start or
    digit bytes). -/
def IsValidJsIdentBytes (bytes : List Std.U8) : Prop :=
  0 < bytes.length ∧
  (∀ (hNonEmpty : 0 < bytes.length), IsJsIdentStartByte (bytes[0]'hNonEmpty).val) ∧
  (∀ pos (hIn : pos < bytes.length),
    IsJsIdentStartByte (bytes[pos]'hIn).val ∨ IsJsIdentDigitByte (bytes[pos]'hIn).val)

end BuriKernel.Verification.JsMangle
