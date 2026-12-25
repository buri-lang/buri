import BuriKernel.Verification.LlvmAttrsSpec
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's LLVM Function-Attribute Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.llvm_attrs.*`), which is called directly by
`crates/llvm/src/compiler/backend/llvm/attrs.rs`:

1. `opaque_or_effectful_or_rc_counts_is_everything`: opaque calls, effectful
   functions, or RC-counted functions ALWAYS get `memory(readwrite)` (`0xFF`)
   and NEVER get `speculatable`.
2. `speculatable_implies_pure_total_and_readnone`: `speculatable` is emitted
   ONLY when the function is `Pure`, cannot abort, is not opaque, cannot
   diverge, does not allocate, has no `rc_counts`, and has exact `memory(none)`
   (`0`), plus `willreturn` and `mustprogress`.
3. `willreturn_implies_pure_nonaborting_nondiverging`: `willreturn` (and
   `mustprogress`) is emitted ONLY when `purity = Pure`, `canAbort = false`,
   `observed.aborts = false`, `observed.opaque = false`, and
   `observed.may_diverge = false`.
4. `writes_args_or_sret_preserves_argmem_write`: if a function writes through
   an argument or `sret` pointer (and argument memory is reachable), LLVM's
   `ArgMem: Mod` bit is guaranteed set so LLVM never treats the argument as
   read-only.
5. `allocating_sets_inaccessible_errno_other`: any allocating function sets
   `InaccessibleMem: RefMod`, `ErrnoMem: RefMod`, and `Other: Mod`.
6. `indirect_param_sets_far_access`: any function taking an indirect parameter
   sets `Other: Ref`, and if it also writes arguments, sets `Other: Mod`.
7. `compute_raw_memory_effects_monotone`: adding any observed effect (via
   `Observed.join_with`) can only widen the `MemoryEffects` bitmask, never drop
   a required effect bit.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.llvm_attrs

namespace BuriKernel.Verification.LlvmAttrs

/-! ## Closed-Form Pure Reduction of Hax-Extracted `llvm_attrs` -/

private theorem u64_shl_u32_ok (value : Std.U64) (shiftAmt : Std.U32)
    (hLt : shiftAmt.val < 64) :
    (value <<< shiftAmt) = ok ⟨value.bv <<< shiftAmt.val⟩ := by
  change UScalar.shiftLeft_UScalar value shiftAmt = ok ⟨value.bv <<< shiftAmt.val⟩
  unfold UScalar.shiftLeft_UScalar UScalar.shiftLeft
  simp [hLt, BitVec.shiftLeft_eq]

private def modRefBits : ModRef → BitVec 64
  | .None => 0#64
  | .Ref => 1#64
  | .Mod => 2#64
  | .RefMod => 3#64

private theorem memory_effects_with_eval
    (baseEffects : MemoryEffects) (location : Location) (accessKind : ModRef) :
    MemoryEffects.with baseEffects location accessKind =
      ok ⟨baseEffects.bv ||| (modRefBits accessKind <<< locationBitShift location)⟩ := by
  unfold MemoryEffects.with
  cases location <;> cases accessKind <;>
    simp only [ModRef.code, Location.shift, bind_ok, lift, modRefBits, locationBitShift]
  all_goals
    rw [u64_shl_u32_ok _ _ (by decide)]
    simp only [bind_ok]
    rfl

private theorem memory_effects_without_eval
    (baseEffects : MemoryEffects) (location : Location) :
    MemoryEffects.without baseEffects location =
      ok ⟨baseEffects.bv &&& ~~~(3#64 <<< locationBitShift location)⟩ := by
  unfold MemoryEffects.without
  cases location <;>
    simp only [Location.shift, bind_ok, lift, locationBitShift]
  all_goals
    rw [u64_shl_u32_ok _ _ (by decide)]
    simp only [bind_ok]
    rfl

/-- Pure bitvector helper for the non-opaque, non-effectful, non-RC-counted path. -/
private def coreMemoryBits
    (writesArgs allocates readsFar writesFar aborts : Bool) : BitVec 64 :=
  let base := if writesArgs then 3#64 else 1#64
  let withAlloc := if allocates then base ||| 0xBC#64 else base
  let withRead := if readsFar then withAlloc ||| 0x40#64 else withAlloc
  let withWrite := if writesFar then withRead ||| 0x80#64 else withRead
  if aborts then withWrite ||| 0x08#64 else withWrite

/-- Pure bitvector mirror of `compute_raw_memory_effects`. -/
private def rawMemoryBits
    (purity : Purity) (canAbort : Bool) (observed : Observed) (rcCounts : Bool) : BitVec 64 :=
  if observed.opaque || rcCounts then
    255#64
  else
    match purity with
    | .Effectful => 255#64
    | .Pure =>
      coreMemoryBits observed.writes_args observed.allocates
        observed.reads_far observed.writes_far (canAbort || observed.aborts)
    | .Allocating =>
      coreMemoryBits observed.writes_args true
        observed.reads_far observed.writes_far (canAbort || observed.aborts)

/-- Pure bitvector mirror of `narrow_memory_effects`. -/
private def narrowMemoryBits
    (rawBits : BitVec 64) (reachesArgMemory hasSret : Bool) : BitVec 64 :=
  if rawBits == 255#64 || reachesArgMemory || hasSret then
    rawBits
  else
    rawBits &&& ~~~3#64

/-- Pure mirror of `compute_func_attrs`. -/
private def computeFuncAttrsPure
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool) : FuncAttrs :=
  let adjusted : Observed :=
    { allocates := observed.allocates
    , aborts := observed.aborts
    , «opaque» := observed.opaque
    , writes_args := observed.writes_args || hasSret
    , reads_far := observed.reads_far || hasIndirectParam
    , writes_far := observed.writes_far || (hasIndirectParam && observed.writes_args)
    , may_diverge := observed.may_diverge
    , recurses := observed.recurses }
  let rawBits := rawMemoryBits purity canAbort adjusted rcCounts
  let finalBits := narrowMemoryBits rawBits reachesArgMemory hasSret
  let terminates :=
    (match purity with | .Pure => true | _ => false) &&
    !canAbort && !adjusted.aborts && !adjusted.opaque && !adjusted.may_diverge
  { memory := ⟨finalBits⟩
  , willreturn := terminates
  , mustprogress := terminates
  , speculatable := terminates && (finalBits == 0#64) }

private theorem core_chain_eval
    (writesArgs allocates readsFar writesFar aborts : Bool) :
    (do
      let base ← if writesArgs then MemoryEffects.arg_readwrite else MemoryEffects.arg_read
      let with_alloc ← if allocates then MemoryEffects.and_allocates base else ok base
      let with_far ← MemoryEffects.and_far with_alloc readsFar writesFar
      if aborts then MemoryEffects.and_may_abort with_far else ok with_far) =
      ok ⟨coreMemoryBits writesArgs allocates readsFar writesFar aborts⟩ := by
  unfold MemoryEffects.arg_read MemoryEffects.arg_readwrite MemoryEffects.none
    MemoryEffects.and_allocates MemoryEffects.and_far MemoryEffects.and_may_abort
  cases writesArgs <;> cases allocates <;> cases readsFar <;> cases writesFar <;> cases aborts <;>
    simp only [memory_effects_with_eval, bind_ok, Bool.false_eq_true, ↓reduceIte,
      coreMemoryBits, modRefBits, locationBitShift] <;>
    (apply congrArg ok; apply UScalar.eq_of_val_eq; decide)

private theorem compute_raw_memory_effects_eval
    (purity : Purity) (canAbort : Bool) (observed : Observed) (rcCounts : Bool) :
    compute_raw_memory_effects purity canAbort observed rcCounts =
      ok ⟨rawMemoryBits purity canAbort observed rcCounts⟩ := by
  unfold compute_raw_memory_effects MemoryEffects.everything
  cases hOpaque : observed.opaque
  · cases hRc : rcCounts
    · simp only [Bool.false_eq_true, ↓reduceIte, rawMemoryBits, Bool.or_false]
      cases purity
      · cases hAlloc : observed.allocates
        · simp only [Bool.false_eq_true, ↓reduceIte, Bool.or_false, bind_ok, hOpaque]
          have hStep := core_chain_eval observed.writes_args false
            observed.reads_far observed.writes_far (canAbort || observed.aborts)
          simpa [hAlloc] using hStep
        · simp only [Bool.true_or, ↓reduceIte, bind_ok, hOpaque]
          have hStep := core_chain_eval observed.writes_args true
            observed.reads_far observed.writes_far (canAbort || observed.aborts)
          simpa [hAlloc] using hStep
      · cases hAlloc : observed.allocates
        · simp only [Bool.or_true, ↓reduceIte, bind_ok, hOpaque]
          exact core_chain_eval observed.writes_args true
            observed.reads_far observed.writes_far (canAbort || observed.aborts)
        · simp only [Bool.or_true, ↓reduceIte, bind_ok, hOpaque]
          exact core_chain_eval observed.writes_args true
            observed.reads_far observed.writes_far (canAbort || observed.aborts)
      · cases hAlloc : observed.allocates <;>
          (simp only [Bool.false_eq_true, ↓reduceIte, bind_ok, hOpaque]; rfl)
    · simp only [rawMemoryBits, hOpaque, Bool.or_true, ↓reduceIte]; rfl
  · simp only [rawMemoryBits, hOpaque, Bool.true_or, ↓reduceIte]; rfl

private theorem narrow_memory_effects_eval
    (rawEffects : MemoryEffects) (reachesArgMemory hasSret : Bool) :
    narrow_memory_effects rawEffects reachesArgMemory hasSret =
      ok ⟨narrowMemoryBits rawEffects.bv reachesArgMemory hasSret⟩ := by
  unfold narrow_memory_effects MemoryEffects.is_everything
  simp only [memory_effects_without_eval, bind_ok, locationBitShift, narrowMemoryBits]
  by_cases hAll : rawEffects = 255#u64
  · subst hAll
    rfl
  · have hNeBv : rawEffects.bv ≠ 255#64 := by
      intro hEq
      apply hAll
      cases rawEffects; simp at hEq; subst hEq; rfl
    have hBeqFalse : (rawEffects.bv == 255#64) = false := beq_false_of_ne hNeBv
    cases reachesArgMemory <;> cases hasSret <;> simp [hAll, hBeqFalse]

private theorem compute_func_attrs_eval
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool) :
    compute_func_attrs purity canAbort observed hasIndirectParam
      reachesArgMemory hasSret rcCounts =
      ok (computeFuncAttrsPure purity canAbort observed hasIndirectParam
        reachesArgMemory hasSret rcCounts) := by
  unfold compute_func_attrs MemoryEffects.bits
  rw [compute_raw_memory_effects_eval, bind_ok]
  rw [narrow_memory_effects_eval, bind_ok]
  cases purity <;> cases canAbort <;> cases hAb : observed.aborts <;>
    cases hOp : observed.opaque <;> cases hDiv : observed.may_diverge
  all_goals
    try (simp [computeFuncAttrsPure, bind_ok, hAb, hOp, hDiv]; done)
  simp only [computeFuncAttrsPure, hAb, hOp, hDiv, Bool.false_eq_true, Bool.not_false,
    Bool.and_true, Bool.true_and, ↓reduceIte, bind_ok]
  apply congrArg ok
  congr 1
  let finalBits : BitVec 64 :=
    narrowMemoryBits
      (rawMemoryBits Purity.Pure false
        { allocates := observed.allocates
        , aborts := false
        , «opaque» := false
        , writes_args := observed.writes_args || hasSret
        , reads_far := observed.reads_far || hasIndirectParam
        , writes_far := observed.writes_far || (hasIndirectParam && observed.writes_args)
        , may_diverge := false
        , recurses := observed.recurses }
        rcCounts)
      reachesArgMemory hasSret
  by_cases hZero : (⟨finalBits⟩ : MemoryEffects) = 0#u64
  · have hZeroBv : finalBits = 0#64 := congrArg UScalar.bv hZero
    change decide ((⟨finalBits⟩ : MemoryEffects) = 0#u64) = (finalBits == 0#64)
    simp [hZeroBv]
    rfl
  · have hNeBv : finalBits ≠ 0#64 := by
      intro hEq; apply hZero; exact UScalar.eq_of_val_eq (congrArg BitVec.toNat hEq)
    change decide ((⟨finalBits⟩ : MemoryEffects) = 0#u64) = (finalBits == 0#64)
    simp [hZero, beq_false_of_ne hNeBv]

private theorem ok_func_attrs_inj {leftAttrs rightAttrs : FuncAttrs}
    (hEq : (ok leftAttrs : RustM FuncAttrs) = ok rightAttrs) : leftAttrs = rightAttrs := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_mem_inj {leftEffects rightEffects : MemoryEffects}
    (hEq : (ok leftEffects : RustM MemoryEffects) = ok rightEffects) :
    leftEffects = rightEffects := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-! ## Section 1: Opaque / Effectful / RC-Counted Conservatism -/

/-- Any opaque, effectful, or RC-counted function receives the full `0xFF`
    `MemoryEffects.everything` mask and is never marked `speculatable`. -/
theorem opaque_or_effectful_or_rc_counts_is_everything
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool)
    (attrs : FuncAttrs)
    (hCompute :
      compute_func_attrs purity canAbort observed hasIndirectParam
        reachesArgMemory hasSret rcCounts = ok attrs)
    (hConservative : observed.opaque = true ∨ purity = .Effectful ∨ rcCounts = true) :
    attrs.memory = 255#u64 ∧ attrs.speculatable = false := by
  rw [compute_func_attrs_eval] at hCompute
  have hEq := ok_func_attrs_inj hCompute.symm
  subst hEq
  have hRawAll : rawMemoryBits purity canAbort
      { allocates := observed.allocates
      , aborts := observed.aborts
      , «opaque» := observed.opaque
      , writes_args := observed.writes_args || hasSret
      , reads_far := observed.reads_far || hasIndirectParam
      , writes_far := observed.writes_far || (hasIndirectParam && observed.writes_args)
      , may_diverge := observed.may_diverge
      , recurses := observed.recurses } rcCounts = 255#64 := by
    rcases hConservative with hOpaque | hEff | hRc
    · simp [rawMemoryBits, hOpaque]
    · subst hEff; unfold rawMemoryBits; cases observed.opaque <;> cases rcCounts <;> simp
    · simp [rawMemoryBits, hRc]
  dsimp only [computeFuncAttrsPure]
  rw [hRawAll]
  simp [narrowMemoryBits]
  rfl

/-! ## Section 2: `speculatable` and `willreturn` Soundness -/

private theorem core_memory_bits_zero_iff
    (writesArgs allocates readsFar writesFar aborts reachesArgMemory hasSret : Bool) :
    narrowMemoryBits (coreMemoryBits writesArgs allocates readsFar writesFar aborts)
      reachesArgMemory hasSret = 0#64 →
    allocates = false ∧ readsFar = false ∧ writesFar = false ∧ aborts = false := by
  cases writesArgs <;> cases allocates <;> cases readsFar <;> cases writesFar <;>
    cases aborts <;> cases reachesArgMemory <;> cases hasSret <;>
    decide

/-- **Headline LLVM Soundness Theorem**: `speculatable` is emitted ONLY for
    pure, non-aborting, non-opaque, non-diverging, non-allocating functions
    whose final memory mask is `memory(none)` (`0`) and that also carry
    `willreturn` and `mustprogress`. -/
theorem speculatable_implies_pure_total_and_readnone
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool)
    (attrs : FuncAttrs)
    (hCompute :
      compute_func_attrs purity canAbort observed hasIndirectParam
        reachesArgMemory hasSret rcCounts = ok attrs)
    (hSpeculatable : attrs.speculatable = true) :
    purity = .Pure ∧
    canAbort = false ∧
    observed.aborts = false ∧
    observed.opaque = false ∧
    observed.may_diverge = false ∧
    observed.allocates = false ∧
    rcCounts = false ∧
    attrs.memory = 0#u64 ∧
    attrs.willreturn = true ∧
    attrs.mustprogress = true := by
  rw [compute_func_attrs_eval] at hCompute
  have hEq := ok_func_attrs_inj hCompute.symm
  subst hEq
  dsimp only [computeFuncAttrsPure] at hSpeculatable ⊢
  have ⟨hTerm, hMemZeroEq⟩ := Bool.and_eq_true_iff.mp hSpeculatable
  have hMemZero :
      narrowMemoryBits
        (rawMemoryBits purity canAbort
          { allocates := observed.allocates
          , aborts := observed.aborts
          , «opaque» := observed.opaque
          , writes_args := observed.writes_args || hasSret
          , reads_far := observed.reads_far || hasIndirectParam
          , writes_far := observed.writes_far || (hasIndirectParam && observed.writes_args)
          , may_diverge := observed.may_diverge
          , recurses := observed.recurses }
          rcCounts)
        reachesArgMemory hasSret = 0#64 := eq_of_beq hMemZeroEq
  have hPure : purity = .Pure := by
    cases purity <;> simp at hTerm ⊢
  subst hPure
  have hCanAbort : canAbort = false := by cases canAbort <;> simp at hTerm ⊢
  have hObsAborts : observed.aborts = false := by cases h : observed.aborts <;> simp [h] at hTerm ⊢
  have hObsOpaque : observed.opaque = false := by cases h : observed.opaque <;> simp [h] at hTerm ⊢
  have hObsDiv : observed.may_diverge = false := by
    cases h : observed.may_diverge <;> simp [h] at hTerm ⊢
  have hRcFalse : rcCounts = false := by
    cases rcCounts
    · rfl
    · simp [rawMemoryBits, narrowMemoryBits] at hMemZero
  subst hRcFalse
  have hAllocFalse : observed.allocates = false := by
    simp only [rawMemoryBits, hObsOpaque, Bool.or_false, Bool.false_eq_true, ↓reduceIte] at hMemZero
    exact (core_memory_bits_zero_iff _ _ _ _ _ _ _ hMemZero).1
  refine ⟨rfl, hCanAbort, hObsAborts, hObsOpaque, hObsDiv, hAllocFalse, rfl, ?_, hTerm, hTerm⟩
  exact UScalar.eq_of_val_eq (congrArg BitVec.toNat hMemZero)

/-- `willreturn` is emitted ONLY for pure, non-aborting, non-opaque,
    non-diverging functions, and always coincides with `mustprogress`. -/
theorem willreturn_implies_pure_nonaborting_nondiverging
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool)
    (attrs : FuncAttrs)
    (hCompute :
      compute_func_attrs purity canAbort observed hasIndirectParam
        reachesArgMemory hasSret rcCounts = ok attrs)
    (hWillReturn : attrs.willreturn = true) :
    purity = .Pure ∧
    canAbort = false ∧
    observed.aborts = false ∧
    observed.opaque = false ∧
    observed.may_diverge = false ∧
    attrs.mustprogress = true := by
  rw [compute_func_attrs_eval] at hCompute
  have hEq := ok_func_attrs_inj hCompute.symm
  subst hEq
  dsimp only [computeFuncAttrsPure] at hWillReturn ⊢
  have hPure : purity = .Pure := by cases purity <;> simp at hWillReturn ⊢
  have hCanAbort : canAbort = false := by cases canAbort <;> simp at hWillReturn ⊢
  have hObsAborts : observed.aborts = false := by
    cases h : observed.aborts <;> simp [h] at hWillReturn ⊢
  have hObsOpaque : observed.opaque = false := by
    cases h : observed.opaque <;> simp [h] at hWillReturn ⊢
  have hObsDiv : observed.may_diverge = false := by
    cases h : observed.may_diverge <;> simp [h] at hWillReturn ⊢
  exact ⟨hPure, hCanAbort, hObsAborts, hObsOpaque, hObsDiv, hWillReturn⟩

/-! ## Section 3: Memory-Effect Bit Coverage & Monotonicity -/

private theorem core_writes_args_sets_argmem_mod
    (allocates readsFar writesFar aborts : Bool) :
    (coreMemoryBits true allocates readsFar writesFar aborts &&& (2#64 <<< 0)) = (2#64 <<< 0) := by
  cases allocates <;> cases readsFar <;> cases writesFar <;> cases aborts <;> decide

private theorem core_allocates_sets_inaccessible_errno_other
    (writesArgs readsFar writesFar aborts reachesArgMemory hasSret : Bool) :
    let bits := narrowMemoryBits (coreMemoryBits writesArgs true readsFar writesFar aborts)
      reachesArgMemory hasSret
    (bits &&& (3#64 <<< 2)) = (3#64 <<< 2) ∧
    (bits &&& (3#64 <<< 4)) = (3#64 <<< 4) ∧
    (bits &&& (2#64 <<< 6)) = (2#64 <<< 6) := by
  cases writesArgs <;> cases readsFar <;> cases writesFar <;>
    cases aborts <;> cases reachesArgMemory <;> cases hasSret <;> decide

private theorem core_far_read_sets_other_ref
    (writesArgs allocates writesFar aborts reachesArgMemory hasSret : Bool) :
    let bits := narrowMemoryBits (coreMemoryBits writesArgs allocates true writesFar aborts)
      reachesArgMemory hasSret
    (bits &&& (1#64 <<< 6)) = (1#64 <<< 6) := by
  cases writesArgs <;> cases allocates <;> cases writesFar <;>
    cases aborts <;> cases reachesArgMemory <;> cases hasSret <;> decide

private theorem core_far_write_sets_other_mod
    (writesArgs allocates readsFar aborts reachesArgMemory hasSret : Bool) :
    let bits := narrowMemoryBits (coreMemoryBits writesArgs allocates readsFar true aborts)
      reachesArgMemory hasSret
    (bits &&& (2#64 <<< 6)) = (2#64 <<< 6) := by
  cases writesArgs <;> cases allocates <;> cases readsFar <;>
    cases aborts <;> cases reachesArgMemory <;> cases hasSret <;> decide

private theorem narrow_everything_eq (reachesArgMemory hasSret : Bool) :
    narrowMemoryBits 255#64 reachesArgMemory hasSret = 255#64 := by
  simp [narrowMemoryBits]

/-- Whenever a function writes to argument memory or returns via `sret` (and
    argument memory is reachable), `ArgMem: Mod` (bit 1) is guaranteed set so
    LLVM can never optimize calls as `argmem: read`. -/
theorem writes_args_or_sret_preserves_argmem_write
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool)
    (attrs : FuncAttrs)
    (hCompute :
      compute_func_attrs purity canAbort observed hasIndirectParam
        reachesArgMemory hasSret rcCounts = ok attrs)
    (hWrites : observed.writes_args = true ∨ hasSret = true)
    (hReachable : reachesArgMemory = true ∨ hasSret = true) :
    PermitsLocationAccess attrs.memory .ArgMem 2#64 := by
  rw [compute_func_attrs_eval] at hCompute
  have hEq := ok_func_attrs_inj hCompute.symm
  subst hEq
  have hAdjWrites : (observed.writes_args || hasSret) = true := by
    rcases hWrites with hW | hS
    · simp [hW]
    · simp [hS]
  have hNoNarrow : ∀ (bits : BitVec 64),
      narrowMemoryBits bits reachesArgMemory hasSret = bits := by
    intro bits
    unfold narrowMemoryBits
    rcases hReachable with hR | hS
    · simp [hR]
    · simp [hS]
  change (narrowMemoryBits _ reachesArgMemory hasSret &&& (2#64 <<< 0)) = (2#64 <<< 0)
  rw [hNoNarrow]
  unfold rawMemoryBits
  cases observed.opaque <;> cases rcCounts
  · simp only [Bool.or_false, Bool.false_eq_true, ↓reduceIte, hAdjWrites]
    cases purity
    · exact core_writes_args_sets_argmem_mod _ _ _ _
    · exact core_writes_args_sets_argmem_mod _ _ _ _
    · dsimp only; decide
  · simp only [Bool.or_true, ↓reduceIte]; decide
  · simp only [Bool.true_or, ↓reduceIte]; decide
  · simp only [Bool.true_or, ↓reduceIte]; decide

/-- Any allocating function (`purity = Allocating` or `observed.allocates = true`)
    sets `InaccessibleMem: RefMod`, `ErrnoMem: RefMod`, and `Other: Mod`. -/
theorem allocating_sets_inaccessible_errno_other
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (hasIndirectParam reachesArgMemory hasSret rcCounts : Bool)
    (attrs : FuncAttrs)
    (hCompute :
      compute_func_attrs purity canAbort observed hasIndirectParam
        reachesArgMemory hasSret rcCounts = ok attrs)
    (hAlloc : purity = .Allocating ∨ observed.allocates = true) :
    PermitsLocationAccess attrs.memory .InaccessibleMem 3#64 ∧
    PermitsLocationAccess attrs.memory .ErrnoMem 3#64 ∧
    PermitsLocationAccess attrs.memory .Other 2#64 := by
  rw [compute_func_attrs_eval] at hCompute
  have hEq := ok_func_attrs_inj hCompute.symm
  subst hEq
  dsimp only [PermitsLocationAccess, locationBitShift, computeFuncAttrsPure]
  unfold rawMemoryBits
  cases observed.opaque <;> cases rcCounts
  · simp only [Bool.or_false, Bool.false_eq_true, ↓reduceIte]
    cases purity
    · have hObsAlloc : observed.allocates = true := by
        rcases hAlloc with hImp | hTrue
        · cases hImp
        · exact hTrue
      rw [hObsAlloc]
      exact core_allocates_sets_inaccessible_errno_other _ _ _ _ _ _
    · exact core_allocates_sets_inaccessible_errno_other _ _ _ _ _ _
    · simp only [narrow_everything_eq]; decide
  · simp only [Bool.or_true, ↓reduceIte, narrow_everything_eq]; decide
  · simp only [Bool.true_or, ↓reduceIte, narrow_everything_eq]; decide
  · simp only [Bool.true_or, ↓reduceIte, narrow_everything_eq]; decide

/-- Any function taking an indirect parameter marks `Other: Ref` (and `Other: Mod`
    if it also writes through argument pointers). -/
theorem indirect_param_sets_far_access
    (purity : Purity) (canAbort : Bool) (observed : Observed)
    (reachesArgMemory hasSret rcCounts : Bool)
    (attrs : FuncAttrs)
    (hCompute :
      compute_func_attrs purity canAbort observed true
        reachesArgMemory hasSret rcCounts = ok attrs) :
    PermitsLocationAccess attrs.memory .Other 1#64 ∧
    (observed.writes_args = true → PermitsLocationAccess attrs.memory .Other 2#64) := by
  rw [compute_func_attrs_eval] at hCompute
  have hEq := ok_func_attrs_inj hCompute.symm
  subst hEq
  dsimp only [PermitsLocationAccess, locationBitShift, computeFuncAttrsPure]
  unfold rawMemoryBits
  cases observed.opaque <;> cases rcCounts
  · simp only [Bool.or_false, Bool.false_eq_true, ↓reduceIte, Bool.or_true, Bool.true_and]
    cases purity
    · constructor
      · exact core_far_read_sets_other_ref _ _ _ _ _ _
      · intro hWrites
        rw [hWrites]
        simp only [Bool.or_true]
        exact core_far_write_sets_other_mod _ _ _ _ _ _
    · constructor
      · exact core_far_read_sets_other_ref _ _ _ _ _ _
      · intro hWrites
        rw [hWrites]
        simp only [Bool.or_true]
        exact core_far_write_sets_other_mod _ _ _ _ _ _
    · constructor
      · simp only [narrow_everything_eq]; decide
      · intro _; simp only [narrow_everything_eq]; decide
  · constructor <;> (try intro _) <;> simp only [Bool.or_true, ↓reduceIte, narrow_everything_eq] <;> decide
  · constructor <;> (try intro _) <;> simp only [Bool.true_or, ↓reduceIte, narrow_everything_eq] <;> decide
  · constructor <;> (try intro _) <;> simp only [Bool.true_or, ↓reduceIte, narrow_everything_eq] <;> decide

private theorem observed_join_with_eval (firstObs secondObs : Observed) :
    Observed.join_with firstObs secondObs =
      ok { allocates := firstObs.allocates || secondObs.allocates
         , aborts := firstObs.aborts || secondObs.aborts
         , «opaque» := firstObs.opaque || secondObs.opaque
         , writes_args := firstObs.writes_args || secondObs.writes_args
         , reads_far := firstObs.reads_far || secondObs.reads_far
         , writes_far := firstObs.writes_far || secondObs.writes_far
         , may_diverge := firstObs.may_diverge || secondObs.may_diverge
         , recurses := firstObs.recurses || secondObs.recurses } := by
  unfold Observed.join_with
  rfl

private theorem core_memory_bits_monotone
    (wArgs1 wArgs2 alloc1 alloc2 rFar1 rFar2 wFar1 wFar2 abort1 abort2 : Bool) :
    let baseBits := coreMemoryBits wArgs1 alloc1 rFar1 wFar1 abort1
    let joinedBits := coreMemoryBits (wArgs1 || wArgs2) (alloc1 || alloc2)
      (rFar1 || rFar2) (wFar1 || wFar2) (abort1 || abort2)
    (baseBits &&& joinedBits) = baseBits := by
  unfold coreMemoryBits
  bv_decide

private theorem core_memory_bits_le_everything
    (wArgs alloc rFar wFar abort : Bool) :
    (coreMemoryBits wArgs alloc rFar wFar abort &&& 255#64) =
      coreMemoryBits wArgs alloc rFar wFar abort := by
  unfold coreMemoryBits
  bv_decide

/-- Joining additional observed effects (`Observed.join_with`) is monotone on
    `compute_raw_memory_effects`: every effect bit required before joining is
    still set after joining. -/
theorem compute_raw_memory_effects_monotone
    (purity : Purity) (canAbort : Bool)
    (baseObs extraObs joinedObs : Observed)
    (rcCounts : Bool)
    (baseEffects joinedEffects : MemoryEffects)
    (hJoin : Observed.join_with baseObs extraObs = ok joinedObs)
    (hBase : compute_raw_memory_effects purity canAbort baseObs rcCounts = ok baseEffects)
    (hJoined : compute_raw_memory_effects purity canAbort joinedObs rcCounts = ok joinedEffects) :
    MemoryEffectsLe baseEffects joinedEffects := by
  rw [observed_join_with_eval] at hJoin
  have hJoinedDef :
      joinedObs =
        { allocates := baseObs.allocates || extraObs.allocates
        , aborts := baseObs.aborts || extraObs.aborts
        , «opaque» := baseObs.opaque || extraObs.opaque
        , writes_args := baseObs.writes_args || extraObs.writes_args
        , reads_far := baseObs.reads_far || extraObs.reads_far
        , writes_far := baseObs.writes_far || extraObs.writes_far
        , may_diverge := baseObs.may_diverge || extraObs.may_diverge
        , recurses := baseObs.recurses || extraObs.recurses } := by
    have hOpt := congrArg Option.ofRustM hJoin
    simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
  subst hJoinedDef
  rw [compute_raw_memory_effects_eval] at hBase hJoined
  have hBaseEq := ok_mem_inj hBase.symm
  have hJoinedEq := ok_mem_inj hJoined.symm
  subst hBaseEq; subst hJoinedEq
  change (rawMemoryBits purity canAbort baseObs rcCounts &&&
    rawMemoryBits purity canAbort _ rcCounts) = rawMemoryBits purity canAbort baseObs rcCounts
  unfold rawMemoryBits
  cases hOp1 : baseObs.opaque <;> cases hOp2 : extraObs.opaque <;> cases hRc : rcCounts <;>
    cases purity
  all_goals
    try (simp only [Bool.or_true, Bool.or_false, Bool.false_eq_true, ↓reduceIte]; decide)
  · simp only [Bool.or_false, Bool.false_eq_true, ↓reduceIte]
    have hAssoc : (canAbort || (baseObs.aborts || extraObs.aborts)) =
        ((canAbort || baseObs.aborts) || extraObs.aborts) := by
      cases canAbort <;> simp
    rw [hAssoc]
    exact core_memory_bits_monotone baseObs.writes_args extraObs.writes_args
      baseObs.allocates extraObs.allocates baseObs.reads_far extraObs.reads_far
      baseObs.writes_far extraObs.writes_far (canAbort || baseObs.aborts) extraObs.aborts
  · simp only [Bool.or_false, Bool.false_eq_true, ↓reduceIte]
    have hAssoc : (canAbort || (baseObs.aborts || extraObs.aborts)) =
        ((canAbort || baseObs.aborts) || extraObs.aborts) := by
      cases canAbort <;> simp
    rw [hAssoc]
    simpa using core_memory_bits_monotone baseObs.writes_args extraObs.writes_args
      true false baseObs.reads_far extraObs.reads_far
      baseObs.writes_far extraObs.writes_far (canAbort || baseObs.aborts) extraObs.aborts
  · simp only [Bool.or_false, Bool.false_or, Bool.false_eq_true, ↓reduceIte]
    exact core_memory_bits_le_everything _ _ _ _ _
  · simp only [Bool.or_false, Bool.false_or, Bool.false_eq_true, ↓reduceIte]
    exact core_memory_bits_le_everything _ _ _ _ _

end BuriKernel.Verification.LlvmAttrs
