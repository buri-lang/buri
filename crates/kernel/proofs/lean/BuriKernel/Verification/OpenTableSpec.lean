import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Open-Addressing Table Kernel

This file states the declarative specifications for `buri_kernel::open_table`,
which is called directly by `cli/src/commands/lint.rs::Spellings`:

1. `IsPowerOfTwo`: a natural number is `2^k` for some `k`.
2. `ProbeResultInBounds`: any `some idx` returned by bounded probing satisfies
   `idx.val < cap`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.open_table

namespace BuriKernel.Verification.OpenTable

/-- A natural number is an exact power of two (`2^k`). -/
def IsPowerOfTwo (n : Nat) : Prop :=
  ∃ k : Nat, n = 2 ^ k

/-- Every slot index returned by `probe_slot` is strictly less than the table
    capacity `cap` (or `none` when no slot is available). -/
def ProbeResultInBounds (cap : Nat) : Option Std.Usize → Prop
  | none => True
  | some idx => idx.val < cap

end BuriKernel.Verification.OpenTable
