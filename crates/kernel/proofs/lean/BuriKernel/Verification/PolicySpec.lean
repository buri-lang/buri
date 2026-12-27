import BuriKernel.Extraction

/-!
# Formal Specifications for Buri's Package Policy & Reachability Kernel

Mathematical specifications for the Hax-extracted production functions in
`buri_kernel.policy.*`:

- `BytesPrefixSpec pre path`: `pre` is a byte-for-byte prefix of `path`.
- `PackagePrefixSpec pre path`: `path` equals `pre`, or `path` starts with
  `pre` immediately followed by ASCII `'/'` (byte `47#u8`).
- `RecursivePatternSpec pre pkg`: empty prefix matches every package (including
  empty), and non-empty prefix matches iff `PackagePrefixSpec pre pkg`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.policy

namespace BuriKernel.Verification.Policy

/-- Byte-for-byte prefix relation on `List Std.U8`. -/
def BytesPrefixSpec (pre path : List Std.U8) : Prop :=
  pre.length ≤ path.length ∧
  ∀ (i : Nat) (hPre : i < pre.length) (hPath : i < path.length),
    pre[i]'hPre = path[i]'hPath

/-- Path-segment-boundary prefix relation: `path` equals `pre`, or `path`
    begins with `pre` immediately followed by ASCII `'/'` (`47#u8`). -/
def PackagePrefixSpec (pre path : List Std.U8) : Prop :=
  path = pre ∨
  (∃ (hLt : pre.length < path.length),
    BytesPrefixSpec pre path ∧ path[pre.length]'hLt = 47#u8)

/-- Coherent recursive-pattern relation (`//<pre>/...`):
    - An empty prefix matches every package (including the root package `[]`).
    - A non-empty prefix matches iff `PackagePrefixSpec pre pkg` holds. -/
def RecursivePatternSpec (pre pkg : List Std.U8) : Prop :=
  pre = [] ∨ PackagePrefixSpec pre pkg

end BuriKernel.Verification.Policy
