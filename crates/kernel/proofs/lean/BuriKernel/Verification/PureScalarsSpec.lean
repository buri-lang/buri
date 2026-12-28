import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Runtime Scalar-Index Kernel

This file states the mathematical specifications for `buri_kernel::pure_scalars`,
which is the exact `no_std` file `cli/runtime/pure_scalars.rs` shared directly
between `cli/runtime/scalars.rs` and `crates/kernel` (zero mirrored model).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.pure_scalars

namespace BuriKernel.Verification.PureScalars

/-- Mathematical UTF-8 leading-byte predicate: any byte outside the continuation
    range `0x80..0xBF` (`128..191`). -/
def isUtf8ScalarStartSpec (b : Nat) : Prop :=
  b < 128 ∨ b ≥ 192

/-- Mathematical count of UTF-8 scalar start bytes in a byte list. -/
def countStartsSpec : List Std.U8 → Nat
  | [] => 0
  | b :: rest => (if b.val < 128 ∨ b.val ≥ 192 then 1 else 0) + countStartsSpec rest

/-- Mathematical interval containment on unbounded naturals. -/
def indexCoversSpec
    (ixBase ixStart ixLen base start len : Nat) : Prop :=
  ixBase = base ∧ ixStart ≤ start ∧ start + len ≤ ixStart + ixLen

/-- A slice of `u32` checkpoint marks is non-decreasing. -/
def MarksSorted (marks : List Std.U32) : Prop :=
  ∀ i j (hi : i < marks.length) (hj : j < marks.length),
    i ≤ j → (marks[i]'hi).val ≤ (marks[j]'hj).val

end BuriKernel.Verification.PureScalars
