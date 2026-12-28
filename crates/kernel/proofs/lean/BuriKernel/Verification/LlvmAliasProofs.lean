import BuriKernel.Verification.LlvmAliasSpec

/-!
# First-Principles Soundness Proofs for Buri's LLVM Alias & Unique Owned-List Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.llvm_alias.*`), called directly by
`crates/llvm/src/compiler/backend/llvm/{emit.rs, attrs.rs, owned.rs}`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.llvm_alias

namespace BuriKernel.Verification.LlvmAlias

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-- Exact specification of `arg_based_transfer`: loads/allocations/calls
    (`FreshOrLoad`) always break argument provenance, while register
    projections/aggregates (`PropagateAll`) preserve it iff all operands are
    argument-based. -/
theorem arg_based_transfer_sound
    (kind : ArgProvenanceKind) (allOperandsBased : Bool) :
    arg_based_transfer kind allOperandsBased = ok true ↔
      kind = ArgProvenanceKind.PropagateAll ∧ allOperandsBased = true := by
  cases kind <;> cases allOperandsBased <;>
    simp [arg_based_transfer]

/-- `arg_based_meet` is a monotone greatest-fixpoint descent step (`true -> false`
    only): `next` is `true` iff both `current` and `incoming` are `true`,
    `changed` is `true` iff `current` flipped from `true` to `false`, and
    `changed = false` implies `next = current`. -/
theorem arg_based_meet_monotone
    (current incoming next changed : Bool)
    (hMeet : arg_based_meet current incoming = ok (next, changed)) :
    (next = true ↔ current = true ∧ incoming = true) ∧
    (changed = true ↔ current = true ∧ incoming = false) ∧
    (changed = false → next = current) := by
  unfold arg_based_meet at hMeet
  have hPair := ok_val_inj hMeet
  cases current <;> cases incoming <;> cases next <;> cases changed <;>
    simp_all

/-- Exact soundness & completeness of `verify_argument_based_noalias`:
    returns `ok true` iff `ArgBasedProvenanceSpec` holds. -/
theorem verify_argument_based_noalias_sound
    (isEntryParam : Bool) (kind : ArgProvenanceKind)
    (allOperandsBased allIncomingBased : Bool) :
    verify_argument_based_noalias isEntryParam kind allOperandsBased allIncomingBased = ok true ↔
      ArgBasedProvenanceSpec isEntryParam kind allOperandsBased allIncomingBased := by
  unfold verify_argument_based_noalias arg_based_transfer ArgBasedProvenanceSpec
  cases isEntryParam <;> cases kind <;> cases allOperandsBased <;> cases allIncomingBased <;>
    simp

/-- Soundness of `arg_based_mem_access`: every write is classified as either
    an argument-memory write (`writesArgs`) or a default-memory read+write
    (`readsFar` + `writesFar`), never dropped, and reads through non-arg-based
    pointers always set `readsFar`. -/
theorem arg_based_mem_access_sound
    (valueIsArgBased isWrite writesArgs readsFar writesFar : Bool)
    (hMem : arg_based_mem_access valueIsArgBased isWrite =
      ok (writesArgs, readsFar, writesFar)) :
    MemAccessEffectSpec valueIsArgBased isWrite writesArgs readsFar writesFar ∧
    ¬ (writesArgs = true ∧ writesFar = true) ∧
    (isWrite = true → writesArgs = true ∨ writesFar = true) := by
  unfold arg_based_mem_access at hMem
  have hTuple := ok_val_inj hMem
  unfold MemAccessEffectSpec
  cases valueIsArgBased <;> cases isWrite <;> cases writesArgs <;>
    cases readsFar <;> cases writesFar <;> simp_all

/-- Exact specification of `return_noalias_allowed`: LLVM return `noalias` is
    emitted iff there is a single pointer return value and the function does
    not lend from its arguments. -/
theorem return_noalias_allowed_sound
    (retCount : Std.Usize) (retIsPointer lends : Bool) :
    return_noalias_allowed retCount retIsPointer lends = ok true ↔
      retCount.val = 1 ∧ retIsPointer = true ∧ lends = false := by
  unfold return_noalias_allowed
  cases retIsPointer <;> cases lends
  · constructor
    · intro h
      have hB := ok_val_inj h
      simp at hB
    · intro h; cases h.2.1
  · constructor
    · intro h
      have hB := ok_val_inj h
      simp at hB
    · intro h; cases h.2.1
  · constructor
    · intro h
      have hB := ok_val_inj h
      simp at hB
      exact ⟨by simpa using congrArg UScalar.val hB, rfl, rfl⟩
    · rintro ⟨hVal, _, _⟩
      have hEq : retCount = 1#usize := UScalar.eq_of_val_eq (by simpa using hVal)
      simp [hEq]
  · constructor
    · intro h
      have hB := ok_val_inj h
      simp at hB
    · intro h; cases h.2.2

/-- Exact specification of `single_pointer_param_noalias_allowed`: parameter
    `noalias` is emitted iff there is exactly one pointer parameter and no
    `sret` parameter. -/
theorem single_pointer_param_noalias_allowed_sound
    (pointerParamCount : Std.Usize) (hasSret : Bool) :
    single_pointer_param_noalias_allowed pointerParamCount hasSret = ok true ↔
      pointerParamCount.val = 1 ∧ hasSret = false := by
  unfold single_pointer_param_noalias_allowed
  cases hasSret
  · constructor
    · intro h
      have hB := ok_val_inj h
      simp at hB
      exact ⟨by simpa using congrArg UScalar.val hB, rfl⟩
    · rintro ⟨hVal, _⟩
      have hEq : pointerParamCount = 1#usize := UScalar.eq_of_val_eq (by simpa using hVal)
      simp [hEq]
  · constructor
    · intro h
      have hB := ok_val_inj h
      simp at hB
    · intro h; cases h.2

/-- Exact specification of `classify_list_result`: `Fresh` takes priority over
    `keeps`, `FollowsInput` holds iff `!isFresh ∧ keeps`, and `Untracked`
    holds iff `!isFresh ∧ !keeps`. -/
theorem classify_list_result_sound (isFresh keeps : Bool) :
    (classify_list_result isFresh keeps = ok ListResultOwnership.Fresh ↔ isFresh = true) ∧
    (classify_list_result isFresh keeps = ok ListResultOwnership.FollowsInput ↔
      isFresh = false ∧ keeps = true) ∧
    (classify_list_result isFresh keeps = ok ListResultOwnership.Untracked ↔
      isFresh = false ∧ keeps = false) := by
  unfold classify_list_result
  cases isFresh <;> cases keeps <;> simp

/-- Exact specification of `verify_unique_list_use`: a list is approved for
    in-place mutation iff it is freshly allocated/entered and never shared. -/
theorem verify_unique_list_use_sound (isFreshOrEntered isShared : Bool) :
    verify_unique_list_use isFreshOrEntered isShared = ok true ↔
      isFreshOrEntered = true ∧ isShared = false := by
  unfold verify_unique_list_use
  cases isFreshOrEntered <;> cases isShared <;> simp

/-- **Compositional Unique-Ownership Safety Theorem**: any sharing hazard
    (extra operand use, duplicate edge argument, non-jump parameter, or
    reaching splice conflict) causes `list_becomes_shared` to return `true`,
    which unconditionally forces `verify_unique_list_use` to return `false`. -/
theorem unique_list_use_excludes_all_sharing
    (isFreshOrEntered extraOperandUse duplicateEdgeArg nonJumpParam
     sameBlock fwdReaches bwdReaches : Bool)
    (conflict shared : Bool)
    (hConf : is_splice_conflict sameBlock fwdReaches bwdReaches = ok conflict)
    (hShared : list_becomes_shared extraOperandUse duplicateEdgeArg nonJumpParam conflict =
      ok shared)
    (hHazard : AnySharingDisqualifier extraOperandUse duplicateEdgeArg nonJumpParam conflict ∨
      sameBlock = true ∨ fwdReaches = true ∨ bwdReaches = true) :
    verify_unique_list_use isFreshOrEntered shared = ok false := by
  unfold is_splice_conflict at hConf
  unfold list_becomes_shared at hShared
  unfold verify_unique_list_use AnySharingDisqualifier at *
  have hConfEq := ok_val_inj hConf
  have hSharedEq := ok_val_inj hShared
  cases isFreshOrEntered <;> cases extraOperandUse <;> cases duplicateEdgeArg <;>
    cases nonJumpParam <;> cases sameBlock <;> cases fwdReaches <;> cases bwdReaches <;>
    cases conflict <;> cases shared <;> simp_all

/-- Exact specification of `can_promote_following_list`: a `follows` result
    may only enter `known` when its input list is uniquely held at joins, the
    destination is not shared, and the destination is not already known. -/
theorem can_promote_following_list_sound
    (inputJoined destShared destKnown : Bool) :
    can_promote_following_list inputJoined destShared destKnown = ok true ↔
      inputJoined = true ∧ destShared = false ∧ destKnown = false := by
  unfold can_promote_following_list
  cases inputJoined <;> cases destShared <;> cases destKnown <;> simp

/-- Exact specification of `is_useful_loop_param`: a loop-header list parameter
    is taken over on entry iff it reaches a splice and either is passed to a
    taking callee or is not a walk loop with an early element-read exit. -/
theorem is_useful_loop_param_sound (isSpliced isCalled isWalkLoop : Bool) :
    is_useful_loop_param isSpliced isCalled isWalkLoop = ok true ↔
      isSpliced = true ∧ (isCalled = true ∨ isWalkLoop = false) := by
  unfold is_useful_loop_param
  cases isSpliced <;> cases isCalled <;> cases isWalkLoop <;> simp

/-- Exact specification of `is_list_param_eligible` and `is_held_param_taken`. -/
theorem is_list_param_eligible_and_held_taken_sound
    (isList isShared isSafe isSpliced : Bool) :
    (is_list_param_eligible isList isShared = ok true ↔ isList = true ∧ isShared = false) ∧
    (is_held_param_taken isSafe isSpliced = ok true ↔ isSafe = true ∧ isSpliced = true) := by
  unfold is_list_param_eligible is_held_param_taken
  cases isList <;> cases isShared <;> cases isSafe <;> cases isSpliced <;> simp

end BuriKernel.Verification.LlvmAlias
