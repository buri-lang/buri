import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Inlining Shift & RC Lattice Kernel

This file states the mathematical ordering and join specifications for
`buri_kernel::inline`, which is called directly by
`crates/semantics/src/compiler/semantics/layered.rs` (`Shift::of`) and
`crates/middle/src/compiler/middle/rc.rs` (`join`).

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.inline

namespace BuriKernel.Verification.Inline

/-- Numerical rank of a `CountedAnswer` in the 3-point lattice
    `No (0) < Unknown (1) < Yes (2)`. -/
def countedRank (answer : CountedAnswer) : Nat :=
  match answer with
  | .No => 0
  | .Unknown => 1
  | .Yes => 2

/-- Partial order on the 3-point RC lattice `No ≤ Unknown ≤ Yes`. -/
def CountedLe (leftAnswer rightAnswer : CountedAnswer) : Prop :=
  countedRank leftAnswer ≤ countedRank rightAnswer

/-- Declarative list-level join specification on `List CountedAnswer`:
    `Yes` if any element is `Yes`, else `Unknown` if any element is `Unknown`,
    else `No`. -/
def joinCountedListSpec (parts : List CountedAnswer) : CountedAnswer :=
  match parts with
  | [] => CountedAnswer.No
  | CountedAnswer.Yes :: _ => CountedAnswer.Yes
  | CountedAnswer.Unknown :: rest =>
    match joinCountedListSpec rest with
    | CountedAnswer.Yes => CountedAnswer.Yes
    | _ => CountedAnswer.Unknown
  | CountedAnswer.No :: rest => joinCountedListSpec rest

end BuriKernel.Verification.Inline
