import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Shortcut-Fusion Kernel

This file states the declarative combinator admissibility rules for
`buri_kernel::fuse`, which is called directly by
`crates/middle/src/compiler/middle/fuse.rs`.

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.fuse

namespace BuriKernel.Verification.Fuse

/-- Declarative list-producer predicate: only `Map` and `Filter` produce an
    intermediate list that shortcut fusion can eliminate. -/
def IsListProducerSpec (combinator : Combinator) : Prop :=
  combinator = .Map ∨ combinator = .Filter

/-- Declarative fusion-admissibility predicate for `consumer(producer(xs))`. -/
def CanFusePairSpec (consumer producer : Combinator) : Prop :=
  IsListProducerSpec producer ∧
  ¬ (consumer = .Filter ∧ producer = .Map) ∧
  ¬ (consumer = .Map ∧ producer = .Filter)

end BuriKernel.Verification.Fuse
