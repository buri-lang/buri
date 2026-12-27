import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's JS String Escaping & Identifier-Byte Kernel

This file states the declarative specifications for `buri_kernel::js_escape`,
which is called directly by `crates/js/src/compiler/backend/js/ident.rs` and
`cli/src/build/hosted.rs`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.js_escape

namespace BuriKernel.Verification.JsEscape

/-- Exact ASCII `[A-Za-z0-9_$]` specification for a JavaScript identifier byte. -/
def IsJsIdentByteSpec (byteVal : Nat) : Prop :=
  (97 ≤ byteVal ∧ byteVal ≤ 122) ∨
  (65 ≤ byteVal ∧ byteVal ≤ 90) ∨
  (48 ≤ byteVal ∧ byteVal ≤ 57) ∨
  byteVal = 95 ∨
  byteVal = 36

/-- Lexical scanner invariant for a double-quoted JS string literal body:
    every `"` (`34`) is preceded by an unescaped `\`, and the body never ends
    with an unescaped trailing `\` (which would escape the closing `"`). -/
def NoUnescapedQuote : List Std.U8 → Bool → Prop
  | [], escaped => escaped = false
  | _ :: rest, true => NoUnescapedQuote rest false
  | byte :: rest, false =>
      if byte.val = 34 then False
      else if byte.val = 92 then NoUnescapedQuote rest true
      else NoUnescapedQuote rest false

/-- No raw LF (`\n`, byte `10`) appears anywhere in `bytes`. -/
def NoRawLf (bytes : List Std.U8) : Prop :=
  ∀ pos (hIn : pos < bytes.length), (bytes[pos]'hIn).val ≠ 10

/-- No raw CR (`\r`, byte `13`) appears anywhere in `bytes`. -/
def NoRawCr (bytes : List Std.U8) : Prop :=
  ∀ pos (hIn : pos < bytes.length), (bytes[pos]'hIn).val ≠ 13

/-- No raw UTF-8 U+2028 (`0xE2 0x80 0xA8` = `226, 128, 168`) or UTF-8 U+2029
    (`0xE2 0x80 0xA9` = `226, 128, 169`) byte sequence appears anywhere in
    `bytes`. -/
def NoRawUtf8LineOrParaSep (bytes : List Std.U8) : Prop :=
  ∀ pos (hIn : pos + 2 < bytes.length),
    ¬ ((bytes[pos]'(by omega)).val = 226 ∧
       (bytes[pos + 1]'(by omega)).val = 128 ∧
       ((bytes[pos + 2]'hIn).val = 168 ∨ (bytes[pos + 2]'hIn).val = 169))

/-- Combined ECMA-262 double-quoted JS string literal body safety predicate:
    no unescaped `"` (and no dangling trailing `\`), no raw `\n` or `\r`, and
    no raw UTF-8 U+2028 / U+2029 line/paragraph separators. -/
def JsStringBodySafe (bytes : List Std.U8) : Prop :=
  NoUnescapedQuote bytes false ∧
  NoRawLf bytes ∧
  NoRawCr bytes ∧
  NoRawUtf8LineOrParaSep bytes

end BuriKernel.Verification.JsEscape
