import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's JSON Depth & SWAR Escape Kernel

This file states the declarative specifications for `buri_kernel::json`,
which is called directly by `crates/diagnostics/src/{json,diagnostics}.rs`:

1. `byteAt`: extracts little-endian byte lane `0..7` from a 64-bit word.
2. `isQuoteOrEscapeByte`: exact predicate for `"` (`0x22`) or `\` (`0x5c`).
3. `isJsonEscapeByte`: exact predicate for ASCII control bytes `< 0x20`,
   `"` (`0x22`), or `\` (`0x5c`).
4. `firstMatchingLane` & `maskFirstLane`: exact first matching byte lane in
   an 8-byte word versus the lowest nonzero byte lane of a SWAR mask.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.json

namespace BuriKernel.Verification.Json

/-- Extracts byte lane `lane` (`0..7`) from a little-endian 64-bit word. -/
def byteAt (w : BitVec 64) (lane : Nat) : BitVec 8 :=
  (w >>> (lane * 8)).truncate 8

/-- Exact byte predicate for `"` (`0x22`) or `\` (`0x5c`). -/
def isQuoteOrEscapeByte (b : BitVec 8) : Bool :=
  b == 0x22#8 || b == 0x5c#8

/-- Exact byte predicate for JSON-escaped bytes: ASCII control bytes `< 0x20`,
    `"` (`0x22`), or `\` (`0x5c`). -/
def isJsonEscapeByte (b : BitVec 8) : Bool :=
  b < 0x20#8 || b == 0x22#8 || b == 0x5c#8

/-- Whether any byte in the 8-byte word `w` is `"` or `\`. -/
def hasQuoteOrEscape (w : BitVec 64) : Bool :=
  isQuoteOrEscapeByte (byteAt w 0) || isQuoteOrEscapeByte (byteAt w 1) ||
  isQuoteOrEscapeByte (byteAt w 2) || isQuoteOrEscapeByte (byteAt w 3) ||
  isQuoteOrEscapeByte (byteAt w 4) || isQuoteOrEscapeByte (byteAt w 5) ||
  isQuoteOrEscapeByte (byteAt w 6) || isQuoteOrEscapeByte (byteAt w 7)

/-- Whether any byte in the 8-byte word `w` is `< 0x20`, `"`, or `\`. -/
def hasJsonEscape (w : BitVec 64) : Bool :=
  isJsonEscapeByte (byteAt w 0) || isJsonEscapeByte (byteAt w 1) ||
  isJsonEscapeByte (byteAt w 2) || isJsonEscapeByte (byteAt w 3) ||
  isJsonEscapeByte (byteAt w 4) || isJsonEscapeByte (byteAt w 5) ||
  isJsonEscapeByte (byteAt w 6) || isJsonEscapeByte (byteAt w 7)

/-- First (lowest-index) byte lane in `0..7` satisfying `pred`, or `none`. -/
def firstMatchingLane (pred : BitVec 8 → Bool) (w : BitVec 64) : Option Nat :=
  if pred (byteAt w 0) then some 0
  else if pred (byteAt w 1) then some 1
  else if pred (byteAt w 2) then some 2
  else if pred (byteAt w 3) then some 3
  else if pred (byteAt w 4) then some 4
  else if pred (byteAt w 5) then some 5
  else if pred (byteAt w 6) then some 6
  else if pred (byteAt w 7) then some 7
  else none

/-- Lowest nonzero byte lane of a 64-bit SWAR mask (the lane index computed by
    `mask.trailing_zeros() / 8`), or `none` if `m = 0`. -/
def maskFirstLane (m : BitVec 64) : Option Nat :=
  if (m &&& 0x00000000000000ff#64) != 0#64 then some 0
  else if (m &&& 0x000000000000ff00#64) != 0#64 then some 1
  else if (m &&& 0x0000000000ff0000#64) != 0#64 then some 2
  else if (m &&& 0x00000000ff000000#64) != 0#64 then some 3
  else if (m &&& 0x000000ff00000000#64) != 0#64 then some 4
  else if (m &&& 0x0000ff0000000000#64) != 0#64 then some 5
  else if (m &&& 0x00ff000000000000#64) != 0#64 then some 6
  else if (m &&& 0xff00000000000000#64) != 0#64 then some 7
  else none

end BuriKernel.Verification.Json
