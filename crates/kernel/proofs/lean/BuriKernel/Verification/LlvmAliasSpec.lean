import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's LLVM Argument-Based `noalias` & Unique Owned-List Kernel

This file states the declarative specifications for `buri_kernel::llvm_alias`,
called directly by `crates/llvm/src/compiler/backend/llvm/{emit.rs, attrs.rs, owned.rs}`:

1. `ArgBasedProvenanceSpec`: LLVM LangRef pointer-aliasing rule — a value is
   based on a function parameter iff it is an entry parameter or produced by a
   provenance-preserving register operation whose operands and incoming
   block-parameter arguments are all argument-based.
2. `MemAccessEffectSpec`: conservative memory-effect classification for reads
   and writes through argument-based vs non-argument-based pointers.
3. `AnySharingDisqualifier`: any aliasing or control-flow hazard (extra operand
   use, duplicate edge argument, non-jump parameter, or reaching splice
   conflict) that disqualifies a list from unique in-place mutation.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.llvm_alias

namespace BuriKernel.Verification.LlvmAlias

/-- Declarative LangRef argument-based provenance predicate. -/
def ArgBasedProvenanceSpec
    (isEntryParam : Bool) (kind : ArgProvenanceKind)
    (allOperandsBased allIncomingBased : Bool) : Prop :=
  isEntryParam = true ∨
    (kind = ArgProvenanceKind.PropagateAll ∧
     allOperandsBased = true ∧
     allIncomingBased = true)

/-- Declarative memory-effect relation for a read or write through a pointer
    classified as `valueIsArgBased`. -/
def MemAccessEffectSpec
    (valueIsArgBased isWrite writesArgs readsFar writesFar : Bool) : Prop :=
  (writesArgs = true ↔ isWrite = true ∧ valueIsArgBased = true) ∧
  (readsFar = true ↔ valueIsArgBased = false) ∧
  (writesFar = true ↔ isWrite = true ∧ valueIsArgBased = false)

/-- Any condition that may cause a list block to have reference count > 1 or
    be mutated twice along a single execution path without redefinition. -/
def AnySharingDisqualifier
    (extraOperandUse duplicateEdgeArg nonJumpParam spliceConflict : Bool) : Prop :=
  extraOperandUse = true ∨
  duplicateEdgeArg = true ∨
  nonJumpParam = true ∨
  spliceConflict = true

end BuriKernel.Verification.LlvmAlias
