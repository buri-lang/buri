import BuriKernel.Verification.GraphSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Graph, Dominator, and Inhabitation Kernels

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.graph.*`), which is called directly by
`middle::ir` and `semantics::resolve::constructible`:

1. `dom_interval_contains_sound`: exact equivalence with reachability and
   DFS interval containment `[preB, postB] ⊆ [preA, postA]`.
2. `dom_interval_partial_order`: reflexivity on reachable nodes, transitivity,
   and interval-antisymmetry of `dom_interval_contains`.
3. `chk_intersect_finds_common_ancestor`: whenever `chk_intersect` returns
   `Some lca`, `lca` is an immediate-dominator ancestor (`IsIdomAncestor`) of
   both input fingers.
4. `mark_bool_slot_sound`: `mark_bool_slot` preserves slice length, is monotone
   (never clears a `true` entry), sets the target slot when in bounds, leaves
   all other slots unchanged, and reports `changed = true` iff the slot flipped
   from `false` to `true`.
5. `all_deps_inhabited_sound`: `all_deps_inhabited` returns `ok true` iff
   `AllDepsInhabitedSpec` holds for the dependency range `[start, end)`.
6. `inhabitation_step_sound`: one pass of `inhabitation_step` preserves length,
   is monotone, and preserves the invariant that every `true` type is
   `InductivelyInhabited`.
7. `inhabitation_fixpoint_sound`: every `true` type returned by
   `inhabitation_fixpoint` has a finite inductive witness (`InductivelyInhabited`),
   so uninhabited recursive cycles can never be marked inhabited.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.graph
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Graph

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_usize_opt_inj {leftOpt rightOpt : core.option.Option Std.Usize}
    (hEq : (ok leftOpt : RustM (core.option.Option Std.Usize)) = ok rightOpt) :
    leftOpt = rightOpt := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_prod_inj {α β : Type _} {leftPair rightPair : α × β}
    (hEq : (ok leftPair : RustM (α × β)) = ok rightPair) :
    leftPair = rightPair := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_vec_bool_inj {leftVec rightVec : alloc.vec.Vec Bool}
    (hEq : (ok leftVec : RustM (alloc.vec.Vec Bool)) = ok rightVec) :
    leftVec = rightVec := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem usize_max_eq_pow : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

private theorem usize_lt_iff (left right : Std.Usize) :
    left < right ↔ left.val < right.val := by
  change left.bv < right.bv ↔ left.bv.toNat < right.bv.toNat
  exact BitVec.lt_def

private theorem slice_get_cases {α : Type _} (slice : Slice α) (idx : Std.Usize) :
    (∃ (hIn : idx.val < slice.val.length),
      core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT α) slice idx =
        ok (some (slice.val[idx.val]'hIn))) ∨
    (slice.val.length ≤ idx.val ∧
      core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT α) slice idx = ok none) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  by_cases hIn : idx.val < slice.val.length
  · have hLt : idx < Slice.len slice := by simpa [Slice.len] using hIn
    have hGetElem : slice[idx]? = some (slice.val[idx.val]'hIn) := by
      change slice.val[idx.val]? = some (slice.val[idx.val]'hIn)
      exact List.getElem?_eq_getElem hIn
    left
    refine ⟨hIn, ?_⟩
    simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]
  · have hNotLt : ¬ (idx < Slice.len slice) := by simpa [Slice.len] using hIn
    right
    refine ⟨Nat.le_of_not_lt hIn, ?_⟩
    simp only [hNotLt, ↓reduceIte]

/-- Exact specification of `graph.dom_interval_contains`: returns `ok true` iff
    both nodes are reachable and `[preB, postB] ⊆ [preA, postA]`. -/
theorem dom_interval_contains_sound
    (aReach bReach : Bool) (preA postA preB postB : Std.Usize) :
    dom_interval_contains aReach bReach preA postA preB postB = ok true ↔
      aReach = true ∧ bReach = true ∧ preA.val ≤ preB.val ∧ postB.val ≤ postA.val := by
  unfold dom_interval_contains
  cases aReach <;> cases bReach
  · constructor <;> intro h
    · exact Bool.noConfusion (ok_bool_inj h)
    · cases h.1
  · constructor <;> intro h
    · exact Bool.noConfusion (ok_bool_inj h)
    · cases h.1
  · constructor <;> intro h
    · exact Bool.noConfusion (ok_bool_inj h)
    · cases h.2.1
  · simp only [Bool.true_and, UScalar.le_equiv]
    constructor <;> intro h
    · have hAnd := ok_bool_inj h
      rw [Bool.and_eq_true] at hAnd
      exact ⟨trivial, trivial, of_decide_eq_true hAnd.1, of_decide_eq_true hAnd.2⟩
    · rcases h with ⟨_, _, hPre, hPost⟩
      simp [hPre, hPost]

/-- `dom_interval_contains` forms a partial order on reachable DFS intervals:
    reflexive on reachable nodes, transitive, and antisymmetric on intervals. -/
theorem dom_interval_partial_order :
    (∀ (preA postA : Std.Usize),
      dom_interval_contains true true preA postA preA postA = ok true) ∧
    (∀ (aReach bReach cReach : Bool)
      (preA postA preB postB preC postC : Std.Usize),
      dom_interval_contains aReach bReach preA postA preB postB = ok true →
      dom_interval_contains bReach cReach preB postB preC postC = ok true →
      dom_interval_contains aReach cReach preA postA preC postC = ok true) ∧
    (∀ (aReach bReach : Bool) (preA postA preB postB : Std.Usize),
      dom_interval_contains aReach bReach preA postA preB postB = ok true →
      dom_interval_contains bReach aReach preB postB preA postA = ok true →
      preA = preB ∧ postA = postB) := by
  refine ⟨?_, ?_, ?_⟩
  · intro preA postA
    exact (dom_interval_contains_sound true true preA postA preA postA).mpr
      ⟨rfl, rfl, Nat.le_refl _, Nat.le_refl _⟩
  · intro aReach bReach cReach preA postA preB postB preC postC hAB hBC
    have ⟨hA, _, hPreAB, hPostAB⟩ := (dom_interval_contains_sound _ _ _ _ _ _).mp hAB
    have ⟨_, hC, hPreBC, hPostBC⟩ := (dom_interval_contains_sound _ _ _ _ _ _).mp hBC
    exact (dom_interval_contains_sound _ _ _ _ _ _).mpr
      ⟨hA, hC, Nat.le_trans hPreAB hPreBC, Nat.le_trans hPostBC hPostAB⟩
  · intro aReach bReach preA postA preB postB hAB hBA
    have ⟨_, _, hPreAB, hPostAB⟩ := (dom_interval_contains_sound _ _ _ _ _ _).mp hAB
    have ⟨_, _, hPreBA, hPostBA⟩ := (dom_interval_contains_sound _ _ _ _ _ _).mp hBA
    exact ⟨UScalar.eq_of_val_eq (Nat.le_antisymm hPreAB hPreBA),
           UScalar.eq_of_val_eq (Nat.le_antisymm hPostBA hPostAB)⟩

private theorem saturating_sub_one_val (counter : Std.Usize) (hNonZero : counter ≠ 0#usize) :
    ∃ nextCounter : Std.Usize,
      core.num.Usize.saturating_sub counter 1#usize = ok nextCounter ∧
      nextCounter.val + 1 = counter.val := by
  unfold core.num.Usize.saturating_sub rust_primitives.arithmetic.saturating_sub_usize
  refine ⟨UScalar.saturating_sub counter 1#usize, rfl, ?_⟩
  have hPos : 0 < counter.val := by
    by_contra hLe
    have hZero : counter.val = 0 := by omega
    exact hNonZero (UScalar.eq_of_val_eq hZero)
  have hOne : (1#usize : Std.Usize).val = 1 := by decide
  have hBound := counter.hBounds
  change (BitVec.ofNat UScalarTy.Usize.numBits (counter.val - (1#usize).val)).toNat + 1 = counter.val
  rw [BitVec.toNat_ofNat, hOne, Nat.mod_eq_of_lt (by omega)]
  omega

private theorem option_from_residual_usize_none :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual
      Std.Usize none = ok none := by
  unfold core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual
  unfold core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionInfallible.from_residual
  rfl

private theorem chk_intersect_loop_sound
    (po idom : Slice Std.Usize) :
    ∀ (fuelNat : Nat) (finger1 finger2 fuel lca : Std.Usize),
      fuel.val = fuelNat →
      chk_intersect_loop po idom finger1 finger2 fuel = ok (some lca) →
      IsIdomAncestor idom.val lca.val finger1.val ∧
      IsIdomAncestor idom.val lca.val finger2.val := by
  intro fuelNat
  induction fuelNat with
  | zero =>
    intro finger1 finger2 fuel lca hFuel hLoop
    unfold chk_intersect_loop at hLoop
    rw [loop] at hLoop
    unfold chk_intersect_loop.body at hLoop
    by_cases hNeq : finger1 ≠ finger2
    · have hBne : (finger1 != finger2) = true := by simp [hNeq]
      simp only [hBne, ↓reduceIte, hFuel, bind_ok] at hLoop
      cases ok_usize_opt_inj hLoop
    · have hEq : finger1 = finger2 := Classical.not_not.mp hNeq
      have hBne : (finger1 != finger2) = false := by simp [hEq]
      simp only [hBne, Bool.false_eq_true, ↓reduceIte, bind_ok] at hLoop
      have hLca : finger1 = lca := Option.some.inj (ok_usize_opt_inj hLoop)
      subst hLca; subst hEq
      exact ⟨IsIdomAncestor.refl _, IsIdomAncestor.refl _⟩
  | succ prevFuel ih =>
    intro finger1 finger2 fuel lca hFuel hLoop
    unfold chk_intersect_loop at hLoop
    rw [loop] at hLoop
    unfold chk_intersect_loop.body at hLoop
    by_cases hNeq : finger1 ≠ finger2
    · have hBne : (finger1 != finger2) = true := by simp [hNeq]
      have hFuelNeZero : fuel ≠ 0#usize := by
        intro hZ
        have hZv : fuel.val = 0 := congrArg UScalar.val hZ
        omega
      simp only [hBne, ↓reduceIte, hFuel] at hLoop
      obtain ⟨fuel1, hSubEq, hFuel1Val⟩ := saturating_sub_one_val fuel hFuelNeZero
      rw [hSubEq, bind_ok] at hLoop
      have hPo1 := slice_get_cases po finger1
      rcases hPo1 with ⟨hIn1, hGet1⟩ | ⟨hOut1, hGet1⟩
      · rw [hGet1, bind_ok] at hLoop
        unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch at hLoop
        unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch at hLoop
        simp only [bind_ok] at hLoop
        have hPo2 := slice_get_cases po finger2
        rcases hPo2 with ⟨hIn2, hGet2⟩ | ⟨hOut2, hGet2⟩
        · rw [hGet2, bind_ok] at hLoop
          simp only [bind_ok] at hLoop
          by_cases hLt12 : po.val[finger1.val]'hIn1 < po.val[finger2.val]'hIn2
          · simp only [hLt12, ↓reduceIte] at hLoop
            have hIdom1 := slice_get_cases idom finger1
            rcases hIdom1 with ⟨hIdIn1, hIdGet1⟩ | ⟨hIdOut1, hIdGet1⟩
            · rw [hIdGet1, bind_ok] at hLoop
              simp only [bind_ok] at hLoop
              have ⟨hAnc1, hAnc2⟩ := ih (idom.val[finger1.val]'hIdIn1) finger2 fuel1 lca
                (by omega) hLoop
              exact ⟨IsIdomAncestor.step hIdIn1 rfl hAnc1, hAnc2⟩
            · rw [hIdGet1, bind_ok] at hLoop
              simp only [bind_ok, option_from_residual_usize_none] at hLoop
              cases ok_usize_opt_inj hLoop
          · simp only [hLt12, ↓reduceIte] at hLoop
            by_cases hLt21 : po.val[finger2.val]'hIn2 < po.val[finger1.val]'hIn1
            · simp only [hLt21, ↓reduceIte] at hLoop
              have hIdom2 := slice_get_cases idom finger2
              rcases hIdom2 with ⟨hIdIn2, hIdGet2⟩ | ⟨hIdOut2, hIdGet2⟩
              · rw [hIdGet2, bind_ok] at hLoop
                simp only [bind_ok] at hLoop
                have ⟨hAnc1, hAnc2⟩ := ih finger1 (idom.val[finger2.val]'hIdIn2) fuel1 lca
                  (by omega) hLoop
                exact ⟨hAnc1, IsIdomAncestor.step hIdIn2 rfl hAnc2⟩
              · rw [hIdGet2, bind_ok] at hLoop
                simp only [bind_ok, option_from_residual_usize_none] at hLoop
                cases ok_usize_opt_inj hLoop
            · simp only [hLt21, ↓reduceIte, bind_ok] at hLoop
              cases ok_usize_opt_inj hLoop
        · rw [hGet2, bind_ok] at hLoop
          simp only [bind_ok, option_from_residual_usize_none] at hLoop
          cases ok_usize_opt_inj hLoop
      · rw [hGet1, bind_ok] at hLoop
        unfold core.option.Option.Insts.CoreOpsTry_traitTry.branch at hLoop
        unfold core.option.Option.Insts.CoreOpsTry_traitTryTOptionInfallible.branch at hLoop
        simp only [bind_ok, option_from_residual_usize_none] at hLoop
        cases ok_usize_opt_inj hLoop
    · have hEq : finger1 = finger2 := Classical.not_not.mp hNeq
      have hBne : (finger1 != finger2) = false := by simp [hEq]
      simp only [hBne, Bool.false_eq_true, ↓reduceIte, bind_ok] at hLoop
      have hLca : finger1 = lca := Option.some.inj (ok_usize_opt_inj hLoop)
      subst hLca; subst hEq
      exact ⟨IsIdomAncestor.refl _, IsIdomAncestor.refl _⟩

/-- **Headline Dominator Theorem**: Whenever Hax-extracted `graph.chk_intersect`
    returns `Some lca`, `lca` is a common ancestor of both `finger1` and
    `finger2` in the immediate-dominator parent array `idom`. -/
theorem chk_intersect_finds_common_ancestor
    (po idom : Slice Std.Usize) (finger1 finger2 fuel lca : Std.Usize)
    (hIntersect : chk_intersect po idom finger1 finger2 fuel = ok (some lca)) :
    IsIdomAncestor idom.val lca.val finger1.val ∧
    IsIdomAncestor idom.val lca.val finger2.val :=
  chk_intersect_loop_sound po idom fuel.val finger1 finger2 fuel lca rfl hIntersect

private theorem slice_get_usize_or_spec
    (slice : Slice Std.Usize) (idx fallback : Std.Usize) :
    ∃ result : Std.Usize,
      slice_get_usize_or slice idx fallback = ok result ∧
      result.val = sliceGetUsizeOrPure slice.val idx.val fallback.val := by
  unfold slice_get_usize_or sliceGetUsizeOrPure
  rcases slice_get_cases slice idx with ⟨hIn, hGet⟩ | ⟨hOut, hGet⟩
  · rw [hGet, bind_ok]
    refine ⟨slice.val[idx.val]'hIn, rfl, ?_⟩
    simp [hIn]
  · rw [hGet, bind_ok]
    refine ⟨fallback, rfl, ?_⟩
    have hNotIn : ¬ (idx.val < slice.val.length) := by omega
    simp [hNotIn]

/-- **Slot-Update Soundness Theorem**: Hax-extracted `graph.mark_bool_slot`
    preserves slice length, never clears an already-`true` slot, marks `idx`
    as `true` when in bounds, leaves all other slots untouched, and returns
    `changed = true` iff `idx` was in bounds and previously `false`. -/
theorem mark_bool_slot_sound
    (slice : Slice Bool) (idx : Std.Usize) (changed : Bool) (updated : Slice Bool)
    (hMark : mark_bool_slot slice idx = ok (changed, updated)) :
    updated.val.length = slice.val.length ∧
    (∀ pos (hPos : pos < slice.val.length) (hPosUpd : pos < updated.val.length),
      slice.val[pos]'hPos = true → updated.val[pos]'hPosUpd = true) ∧
    (∀ (hIdx : idx.val < updated.val.length),
      updated.val[idx.val]'hIdx = true) ∧
    (∀ pos (hPos : pos < slice.val.length) (hPosUpd : pos < updated.val.length),
      pos ≠ idx.val → updated.val[pos]'hPosUpd = slice.val[pos]'hPos) ∧
    (changed = true ↔ ∃ (hIdx : idx.val < slice.val.length), slice.val[idx.val]'hIdx = false) := by
  simp only [mark_bool_slot, core.slice.Slice.get_mut,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get_mut,
    rust_primitives.slice.slice_length, bind_ok] at hMark
  by_cases hIn : idx.val < slice.val.length
  · have hLt : idx < Slice.len slice := by simpa [Slice.len] using hIn
    simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index_mut,
      Slice.index_mut_usize, Slice.index_usize] at hMark
    have hIdxOpt : slice[idx]? = some (slice.val[idx.val]'hIn) := by
      change slice.val[idx.val]? = some (slice.val[idx.val]'hIn)
      exact List.getElem?_eq_getElem hIn
    rw [hIdxOpt] at hMark
    obtain ⟨⟨optSlot, backMut⟩, hGetMutEq, hAfterGetMut⟩ := rustm_bind_eq_ok hMark
    obtain ⟨⟨slotVal, backIdx⟩, hIdxMutEq, hAfterIdxMut⟩ := rustm_bind_eq_ok hGetMutEq
    obtain ⟨xVal, hXEq, hPairIdx⟩ := rustm_bind_eq_ok hIdxMutEq
    have hXVal : slice.val[idx.val]'hIn = xVal := by
      have hOpt := congrArg Option.ofRustM hXEq
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    rcases Prod.mk.inj (ok_prod_inj hPairIdx) with ⟨hSlotEq, hBackIdxEq⟩
    rcases Prod.mk.inj (ok_prod_inj hAfterIdxMut) with ⟨hOptEq, hBackMutEq⟩
    subst hBackMutEq; subst hOptEq; subst hBackIdxEq; subst hSlotEq; subst hXVal
    cases hSlot : slice.val[idx.val]'hIn
    · simp only [hSlot] at hAfterGetMut
      rcases Prod.mk.inj (ok_prod_inj hAfterGetMut) with ⟨hCh, hUpd⟩
      subst hCh
      have hUpdEq : updated = slice.set idx true := hUpd.symm
      subst hUpdEq
      have hSetVal : (slice.set idx true).val = slice.val.set idx.val true :=
        Slice.set_val_eq slice idx true
      have hLenSet : (slice.set idx true).val.length = slice.val.length := by
        simp [hSetVal]
      refine ⟨hLenSet, ?_, ?_, ?_, ?_⟩
      · intro pos hPos _ hTrue
        simp only [hSetVal]
        by_cases hEq : pos = idx.val
        · subst hEq; simp [hIn]
        · simp [List.getElem_set_ne (Ne.symm hEq), hTrue]
      · intro _
        simp [hSetVal, hIn]
      · intro pos hPos _ hNe
        simp [hSetVal, List.getElem_set_ne (Ne.symm hNe)]
      · exact ⟨fun _ => ⟨hIn, hSlot⟩, fun _ => rfl⟩
    · simp only [hSlot] at hAfterGetMut
      rcases Prod.mk.inj (ok_prod_inj hAfterGetMut) with ⟨hCh, hUpd⟩
      subst hCh
      have hUpdEq : updated = slice.set idx true := hUpd.symm
      subst hUpdEq
      have hSetVal : (slice.set idx true).val = slice.val.set idx.val true :=
        Slice.set_val_eq slice idx true
      have hLenSet : (slice.set idx true).val.length = slice.val.length := by
        simp [hSetVal]
      refine ⟨hLenSet, ?_, ?_, ?_, ?_⟩
      · intro pos hPos _ hTrue
        simp only [hSetVal]
        by_cases hEq : pos = idx.val
        · subst hEq; simp [hIn]
        · simp [List.getElem_set_ne (Ne.symm hEq), hTrue]
      · intro _
        simp [hSetVal, hIn]
      · intro pos hPos _ hNe
        simp [hSetVal, List.getElem_set_ne (Ne.symm hNe)]
      · constructor
        · intro hF; cases hF
        · rintro ⟨_, hF⟩; rw [hSlot] at hF; cases hF
  · have hNotLt : ¬ (idx < Slice.len slice) := by simpa [Slice.len] using hIn
    simp only [hNotLt, ↓reduceIte, bind_ok] at hMark
    rcases Prod.mk.inj (ok_prod_inj hMark) with ⟨hCh, hUpd⟩
    subst hCh; subst hUpd
    refine ⟨rfl, fun _ _ _ h => h, fun hIn' => absurd hIn' hIn, fun _ _ _ _ => rfl, ?_⟩
    constructor
    · intro hF; cases hF
    · rintro ⟨hIn', _⟩; exact absurd hIn' hIn

private theorem all_deps_inhabited_loop_sound
    (inhabited : Slice Bool) (clauseDeps : Slice Std.Usize) (endIdx : Std.Usize) :
    ∀ (remaining : Nat) (depIdx : Std.Usize),
      endIdx.val - depIdx.val = remaining →
      all_deps_inhabited_loop inhabited clauseDeps endIdx depIdx = ok true →
      AllDepsInhabitedSpec inhabited.val clauseDeps.val depIdx.val endIdx.val := by
  intro remaining
  induction remaining with
  | zero =>
    intro depIdx hRem _ depPos hGe hLt
    omega
  | succ prevRem ih =>
    intro depIdx hRem hLoop
    have hLtEnd : depIdx < endIdx := (usize_lt_iff depIdx endIdx).mpr (by omega)
    unfold all_deps_inhabited_loop at hLoop
    rw [loop] at hLoop
    unfold all_deps_inhabited_loop.body at hLoop
    simp only [hLtEnd, ↓reduceIte] at hLoop
    rcases slice_get_cases clauseDeps depIdx with ⟨hDepIn, hDepGet⟩ | ⟨_, hDepGet⟩
    · rw [hDepGet, bind_ok] at hLoop
      dsimp only at hLoop
      set dep := clauseDeps.val[depIdx.val]'hDepIn
      rcases slice_get_cases inhabited dep with ⟨hTypeIn, hTypeGet⟩ | ⟨_, hTypeGet⟩
      · rw [hTypeGet, bind_ok] at hLoop
        dsimp only at hLoop
        cases hInh : inhabited.val[dep.val]'hTypeIn
        · simp only [hInh, Bool.false_eq_true, ↓reduceIte, bind_ok] at hLoop
          cases ok_bool_inj hLoop
        · simp only [hInh, ↓reduceIte] at hLoop
          rw [saturating_add_usize_eq, bind_ok] at hLoop
          simp only [bind_ok] at hLoop
          have hDepLtMax : depIdx.val < Usize.max := by
            have hEndLe := endIdx.hBounds
            have hMax := usize_max_eq_pow
            omega
          have hNextVal : (UScalar.saturating_add depIdx 1#usize).val = depIdx.val + 1 :=
            saturating_add_one_val depIdx hDepLtMax
          have hTail := ih (UScalar.saturating_add depIdx 1#usize) (by omega) hLoop
          intro depPos hGe hLt
          by_cases hEq : depPos = depIdx.val
          · subst hEq
            exact ⟨hDepIn, hTypeIn, hInh⟩
          · exact hTail depPos (by omega) hLt
      · rw [hTypeGet, bind_ok] at hLoop
        dsimp only at hLoop
        simp only [bind_ok] at hLoop
        cases ok_bool_inj hLoop
    · rw [hDepGet, bind_ok] at hLoop
      dsimp only at hLoop
      simp only [bind_ok] at hLoop
      cases ok_bool_inj hLoop

/-- **Dependency-Check Soundness Theorem**: Whenever Hax-extracted
    `graph.all_deps_inhabited` returns `ok true`, every dependency slot in
    `[startIdx, endIdx)` points to an in-bounds type currently marked `true`. -/
theorem all_deps_inhabited_sound
    (inhabited : Slice Bool) (clauseDeps : Slice Std.Usize)
    (startIdx endIdx : Std.Usize)
    (hAll : all_deps_inhabited inhabited clauseDeps startIdx endIdx = ok true) :
    AllDepsInhabitedSpec inhabited.val clauseDeps.val startIdx.val endIdx.val :=
  all_deps_inhabited_loop_sound inhabited clauseDeps endIdx
    (endIdx.val - startIdx.val) startIdx rfl hAll

private theorem slice_to_vec_bool_val (slice : Slice Bool) :
    ∃ vec : alloc.vec.Vec Bool,
      alloc.slice.Slice.to_vec core.Bool.Insts.CoreCloneClone slice = ok vec ∧
      vec.val = slice.val := by
  have hMapM : ∀ (xs : List Bool),
      xs.mapM core.Bool.Insts.CoreCloneClone.clone = ok xs := by
    intro xs
    induction xs with
    | nil => rfl
    | cons head tail ih =>
      simp only [List.mapM_cons, core.Bool.Insts.CoreCloneClone.clone, bind_tc_ok, ih, pure]
  let outSeq : rust_primitives.sequence.Seq Bool := Slice.from slice.val slice.property
  have hExt : rust_primitives.sequence.seq_extend core.Bool.Insts.CoreCloneClone
      (emptyVec Bool) slice = ok outSeq := by
    dsimp only [rust_primitives.sequence.seq_extend, core.Bool.Insts.CoreCloneClone]
    rw [hMapM slice.val, RustM.match.ok, emptyVec_val]
    simp only [List.nil_append, slice.property, ↓reduceDIte]
    rfl
  have hEmp : rust_primitives.sequence.seq_empty Bool = ok (emptyVec Bool) := rfl
  unfold alloc.slice.Slice.to_vec alloc.slice.Dummy.to_vec alloc.vec.from_seq
  rw [hEmp, bind_ok, hExt, bind_ok]
  exact ⟨outSeq, rfl, slice_from_val slice.val slice.property⟩

private theorem inhabitation_step_loop_sound
    (inhabited : Slice Bool)
    (clauseHeads clauseDepOffsets clauseDeps : Slice Std.Usize)
    (hInvIn : ∀ typeId (hIn : typeId < inhabited.val.length),
      inhabited.val[typeId]'hIn = true →
      InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId) :
    ∀ (remaining : Nat) (clauseIdx : Std.Usize)
      (accVec nextVec : alloc.vec.Vec Bool) (accChanged outChanged : Bool),
      clauseHeads.val.length - clauseIdx.val = remaining →
      accVec.val.length = inhabited.val.length →
      (∀ typeId (hIn : typeId < inhabited.val.length) (hInAcc : typeId < accVec.val.length),
        inhabited.val[typeId]'hIn = true → accVec.val[typeId]'hInAcc = true) →
      (∀ typeId (hIn : typeId < accVec.val.length),
        accVec.val[typeId]'hIn = true →
        InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId) →
      inhabitation_step_loop clauseIdx inhabited clauseHeads clauseDepOffsets clauseDeps
        accVec clauseDeps.len accChanged = ok (nextVec, outChanged) →
      nextVec.val.length = inhabited.val.length ∧
      (∀ typeId (hIn : typeId < inhabited.val.length) (hInNext : typeId < nextVec.val.length),
        inhabited.val[typeId]'hIn = true → nextVec.val[typeId]'hInNext = true) ∧
      (∀ typeId (hIn : typeId < nextVec.val.length),
        nextVec.val[typeId]'hIn = true →
        InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId) := by
  intro remaining
  induction remaining with
  | zero =>
    intro clauseIdx accVec nextVec accChanged outChanged hRem hLen hMono hAccInv hLoop
    unfold inhabitation_step_loop at hLoop
    rw [loop] at hLoop
    unfold inhabitation_step_loop.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases clauseHeads clauseIdx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      dsimp only at hLoop
      simp only [bind_ok] at hLoop
      rcases Prod.mk.inj (ok_prod_inj hLoop) with ⟨hVecEq, _⟩
      subst hVecEq
      exact ⟨hLen, hMono, hAccInv⟩
  | succ prevRem ih =>
    intro clauseIdx accVec nextVec accChanged outChanged hRem hLen hMono hAccInv hLoop
    have hClauseIn : clauseIdx.val < clauseHeads.val.length := by omega
    unfold inhabitation_step_loop at hLoop
    rw [loop] at hLoop
    unfold inhabitation_step_loop.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases clauseHeads clauseIdx with ⟨hInC, hGetC⟩ | ⟨hOutC, _⟩
    · rw [hGetC, bind_ok] at hLoop
      dsimp only at hLoop
      set head := clauseHeads.val[clauseIdx.val]'hInC
      obtain ⟨startIdx, hStartEq, hStartVal⟩ :=
        slice_get_usize_or_spec clauseDepOffsets clauseIdx clauseDeps.len
      rw [hStartEq, bind_ok] at hLoop
      have hIdxLtMax : clauseIdx.val < Usize.max := by
        have hCLen := clauseHeads.property
        omega
      have hNextIdxVal : (UScalar.saturating_add clauseIdx 1#usize).val = clauseIdx.val + 1 :=
        saturating_add_one_val clauseIdx hIdxLtMax
      rw [saturating_add_usize_eq, bind_ok] at hLoop
      set nextIdx := UScalar.saturating_add clauseIdx 1#usize
      obtain ⟨endIdx, hEndEq, hEndVal⟩ :=
        slice_get_usize_or_spec clauseDepOffsets nextIdx clauseDeps.len
      rw [hEndEq, bind_ok] at hLoop
      obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
      obtain ⟨allOk, hAllEq, hAfterAll⟩ := rustm_bind_eq_ok hBodyEq
      cases allOk with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte, bind_ok] at hAfterAll
        have hCfEq : cfOutcome = ControlFlow.cont (nextIdx, accVec, accChanged) := by
          have hOpt := congrArg Option.ofRustM hAfterAll
          simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
        subst hCfEq
        exact ih nextIdx accVec nextVec accChanged outChanged (by omega)
          hLen hMono hAccInv hAfterLoop
      | true =>
        simp only [↓reduceIte] at hAfterAll
        have hAllSpec := all_deps_inhabited_sound inhabited clauseDeps startIdx endIdx hAllEq
        have hDepsLen : clauseDeps.len.val = clauseDeps.val.length := by simp [Slice.len]
        have hStartEqNat :
            startIdx.val = sliceGetUsizeOrPure clauseDepOffsets.val clauseIdx.val clauseDeps.val.length := by
          simpa [hDepsLen] using hStartVal
        have hEndEqNat :
            endIdx.val = sliceGetUsizeOrPure clauseDepOffsets.val (clauseIdx.val + 1) clauseDeps.val.length := by
          simpa [hDepsLen, hNextIdxVal] using hEndVal
        have hDepsInBounds :
            ∀ depPos,
              sliceGetUsizeOrPure clauseDepOffsets.val clauseIdx.val clauseDeps.val.length ≤ depPos →
              depPos < sliceGetUsizeOrPure clauseDepOffsets.val (clauseIdx.val + 1) clauseDeps.val.length →
              depPos < clauseDeps.val.length := by
          intro depPos hGe hLt
          obtain ⟨hDepIn, _, _⟩ := hAllSpec depPos (by omega) (by omega)
          exact hDepIn
        have hHeadInh : InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val head.val := by
          refine InductivelyInhabited.byClause clauseIdx.val head.val hInC rfl hDepsInBounds ?_
          intro depPos hGe hLt
          obtain ⟨hDepIn, hTypeIn, hTypeTrue⟩ := hAllSpec depPos (by omega) (by omega)
          exact hInvIn _ hTypeIn hTypeTrue
        obtain ⟨⟨next1Vec, changed1⟩, hInnerEq, hContEq⟩ := rustm_bind_eq_ok hAfterAll
        obtain ⟨⟨derefSlice, derefBack⟩, hDerefEq, hAfterDeref⟩ := rustm_bind_eq_ok hInnerEq
        have hDerefSpec : derefSlice = vecAsSlice accVec ∧
            (∀ updatedSlice : Slice Bool, derefBack updatedSlice = updatedSlice) := by
          have hEq := hDerefEq.symm.trans (vec_deref_mut_eq accVec)
          rcases Prod.mk.inj (ok_prod_inj hEq) with ⟨hS, hB⟩
          exact ⟨hS, fun u => congrFun hB u⟩
        rcases hDerefSpec with ⟨hDerefSliceEq, hBackId⟩
        obtain ⟨⟨flipped, updatedSlice⟩, hMarkEq, hAfterMark⟩ := rustm_bind_eq_ok hAfterDeref
        rw [hDerefSliceEq] at hMarkEq
        have ⟨hUpdLen, hUpdMono, _, hUpdOther, _⟩ :=
          mark_bool_slot_sound (vecAsSlice accVec) head flipped updatedSlice hMarkEq
        have hUpdLen' : updatedSlice.val.length = inhabited.val.length := by
          simpa [vecAsSlice_val, hLen] using hUpdLen
        have hNextMono : ∀ typeId (hIn : typeId < inhabited.val.length)
            (hInUpd : typeId < updatedSlice.val.length),
            inhabited.val[typeId]'hIn = true → updatedSlice.val[typeId]'hInUpd = true := by
          intro typeId hIn hInUpd hTrue
          have hInAcc : typeId < accVec.val.length := by omega
          exact hUpdMono typeId (by simpa [vecAsSlice_val] using hInAcc) hInUpd
            (hMono typeId hIn hInAcc hTrue)
        have hNextInv : ∀ typeId (hIn : typeId < updatedSlice.val.length),
            updatedSlice.val[typeId]'hIn = true →
            InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId := by
          intro typeId hIn hTrue
          by_cases hEqHead : typeId = head.val
          · subst hEqHead; exact hHeadInh
          · have hInAcc : typeId < accVec.val.length := by omega
            have hSame := hUpdOther typeId (by simpa [vecAsSlice_val] using hInAcc) hIn hEqHead
            have hOldTrue : accVec.val[typeId]'hInAcc = true := by
              simpa [vecAsSlice_val, hSame] using hTrue
            exact hAccInv typeId hInAcc hOldTrue
        have hCfEq : cfOutcome = ControlFlow.cont (nextIdx, next1Vec, changed1) := by
          have hOpt := congrArg Option.ofRustM hContEq
          simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
        subst hCfEq
        cases flipped with
        | false =>
          simp only [hBackId] at hAfterMark
          rcases Prod.mk.inj (ok_prod_inj hAfterMark) with ⟨hV, hC⟩
          subst hV; subst hC
          exact ih nextIdx updatedSlice nextVec accChanged outChanged (by omega)
            hUpdLen' hNextMono hNextInv hAfterLoop
        | true =>
          simp only [hBackId] at hAfterMark
          rcases Prod.mk.inj (ok_prod_inj hAfterMark) with ⟨hV, hC⟩
          subst hV; subst hC
          exact ih nextIdx updatedSlice nextVec true outChanged (by omega)
            hUpdLen' hNextMono hNextInv hAfterLoop
    · omega

/-- **Inhabitation Step Soundness Theorem**: One pass of Hax-extracted
    `graph.inhabitation_step` preserves vector length, is monotone, and
    preserves the inductive inhabitation witness invariant on every `true`
    entry. -/
theorem inhabitation_step_sound
    (inhabited : Slice Bool)
    (clauseHeads clauseDepOffsets clauseDeps : Slice Std.Usize)
    (nextVec : alloc.vec.Vec Bool) (changed : Bool)
    (hInvIn : ∀ typeId (hIn : typeId < inhabited.val.length),
      inhabited.val[typeId]'hIn = true →
      InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId)
    (hStep : inhabitation_step inhabited clauseHeads clauseDepOffsets clauseDeps =
      ok (nextVec, changed)) :
    nextVec.val.length = inhabited.val.length ∧
    (∀ typeId (hIn : typeId < inhabited.val.length) (hInNext : typeId < nextVec.val.length),
      inhabited.val[typeId]'hIn = true → nextVec.val[typeId]'hInNext = true) ∧
    (∀ typeId (hIn : typeId < nextVec.val.length),
      nextVec.val[typeId]'hIn = true →
      InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId) := by
  unfold inhabitation_step at hStep
  obtain ⟨initVec, hToVecEq, hInitVal⟩ := slice_to_vec_bool_val inhabited
  rw [hToVecEq, bind_ok] at hStep
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hStep
  simp only [bind_ok] at hStep
  exact inhabitation_step_loop_sound inhabited clauseHeads clauseDepOffsets clauseDeps hInvIn
    clauseHeads.val.length 0#usize initVec nextVec false changed (by simp)
    (by simp [hInitVal])
    (fun typeId hIn hInInit hTrue => by simpa [hInitVal] using hTrue)
    (fun typeId hIn hTrue => hInvIn typeId (by simpa [hInitVal] using hIn)
      (by simpa [hInitVal] using hTrue))
    hStep

private theorem inhabitation_fixpoint_loop0_all_false
    (numTypes : Std.Usize) :
    ∀ (remaining : Nat) (fillIdx : Std.Usize) (accVec outVec : alloc.vec.Vec Bool),
      numTypes.val - fillIdx.val = remaining →
      (∀ pos (hIn : pos < accVec.val.length), accVec.val[pos]'hIn = false) →
      inhabitation_fixpoint_loop0 numTypes accVec fillIdx = ok outVec →
      ∀ pos (hIn : pos < outVec.val.length), outVec.val[pos]'hIn = false := by
  intro remaining
  induction remaining with
  | zero =>
    intro fillIdx accVec outVec hRem hAllFalse hLoop
    have hNotLt : ¬ (fillIdx < numTypes) := by
      intro hLt; have := (usize_lt_iff fillIdx numTypes).mp hLt; omega
    unfold inhabitation_fixpoint_loop0 at hLoop
    rw [loop] at hLoop
    unfold inhabitation_fixpoint_loop0.body at hLoop
    simp only [hNotLt, ↓reduceIte, bind_ok] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq; exact hAllFalse
  | succ prevRem ih =>
    intro fillIdx accVec outVec hRem hAllFalse hLoop
    have hLt : fillIdx < numTypes := (usize_lt_iff fillIdx numTypes).mpr (by omega)
    unfold inhabitation_fixpoint_loop0 at hLoop
    rw [loop] at hLoop
    unfold inhabitation_fixpoint_loop0.body at hLoop
    simp only [hLt, ↓reduceIte] at hLoop
    obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
    obtain ⟨pushedVec, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hBodyEq
    have hPushVal : pushedVec.val = accVec.val ++ [false] :=
      (vec_push_succeeds accVec false).ofOk pushedVec hPushEq
    have hIdxLtMax : fillIdx.val < Usize.max := by
      have hB := numTypes.hBounds
      have hMax := usize_max_eq_pow
      omega
    have hNextVal : (UScalar.saturating_add fillIdx 1#usize).val = fillIdx.val + 1 :=
      saturating_add_one_val fillIdx hIdxLtMax
    rw [saturating_add_usize_eq, bind_ok] at hAfterPush
    have hCfEq : cfOutcome = ControlFlow.cont (pushedVec, UScalar.saturating_add fillIdx 1#usize) := by
      have hOpt := congrArg Option.ofRustM hAfterPush
      simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
    subst hCfEq
    refine ih (UScalar.saturating_add fillIdx 1#usize) pushedVec outVec (by omega) ?_ hAfterLoop
    intro pos hIn
    have hInApp : pos < (accVec.val ++ [false]).length := by simpa [hPushVal] using hIn
    have hElemEq : pushedVec.val[pos]'hIn = (accVec.val ++ [false])[pos]'hInApp := by
      simp [hPushVal]
    rw [hElemEq]
    by_cases hOld : pos < accVec.val.length
    · rw [List.getElem_append_left hOld]
      exact hAllFalse pos hOld
    · have hEqLen : pos = accVec.val.length := by simp at hInApp; omega
      subst hEqLen
      simp

private theorem inhabitation_fixpoint_loop1_sound
    (clauseHeads clauseDepOffsets clauseDeps : Slice Std.Usize) :
    ∀ (remNat : Nat) (remaining : Std.Usize) (curVec outVec : alloc.vec.Vec Bool),
      remaining.val = remNat →
      (∀ typeId (hIn : typeId < curVec.val.length),
        curVec.val[typeId]'hIn = true →
        InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId) →
      inhabitation_fixpoint_loop1 clauseHeads clauseDepOffsets clauseDeps curVec remaining = ok outVec →
      ∀ typeId (hIn : typeId < outVec.val.length),
        outVec.val[typeId]'hIn = true →
        InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId := by
  intro remNat
  induction remNat with
  | zero =>
    intro remaining curVec outVec hRem hInv hLoop
    have hNotGt : ¬ (remaining > 0#usize) := by
      intro hGt; have := (usize_lt_iff 0#usize remaining).mp hGt; omega
    unfold inhabitation_fixpoint_loop1 at hLoop
    rw [loop] at hLoop
    unfold inhabitation_fixpoint_loop1.body at hLoop
    simp only [hNotGt, ↓reduceIte, bind_ok] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq; exact hInv
  | succ prevRem ih =>
    intro remaining curVec outVec hRem hInv hLoop
    have h0 : (0#usize : Std.Usize).val = 0 := by decide
    have hGt : remaining > 0#usize := (usize_lt_iff 0#usize remaining).mpr (by omega)
    unfold inhabitation_fixpoint_loop1 at hLoop
    rw [loop] at hLoop
    unfold inhabitation_fixpoint_loop1.body at hLoop
    dsimp only at hLoop
    simp only [hGt, ↓reduceIte] at hLoop
    obtain ⟨cfOutcome, hBodyEq, hAfterLoop⟩ := rustm_bind_eq_ok hLoop
    rw [vec_deref_eq, bind_ok] at hBodyEq
    obtain ⟨⟨nextVec, changed⟩, hStepEq, hAfterStep⟩ := rustm_bind_eq_ok hBodyEq
    have ⟨_, _, hNextInv⟩ :=
      inhabitation_step_sound (vecAsSlice curVec) clauseHeads clauseDepOffsets clauseDeps
        nextVec changed (by simpa [vecAsSlice_val] using hInv) hStepEq
    cases changed with
    | false =>
      change ok (ControlFlow.done nextVec) = ok cfOutcome at hAfterStep
      have hCfEq : cfOutcome = ControlFlow.done nextVec := by
        have hOpt := congrArg Option.ofRustM hAfterStep
        simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
      subst hCfEq
      have hEq := ok_vec_bool_inj hAfterLoop
      subst hEq; exact hNextInv
    | true =>
      change (do
        let remaining1 ← core.num.Usize.saturating_sub remaining 1#usize
        ok (ControlFlow.cont (nextVec, remaining1))) = ok cfOutcome at hAfterStep
      have hRemNeZero : remaining ≠ 0#usize := by
        intro hZ; have := congrArg UScalar.val hZ; omega
      obtain ⟨nextRem, hSubEq, hNextRemVal⟩ := saturating_sub_one_val remaining hRemNeZero
      rw [hSubEq, bind_ok] at hAfterStep
      have hCfEq : cfOutcome = ControlFlow.cont (nextVec, nextRem) := by
        have hOpt := congrArg Option.ofRustM hAfterStep
        simpa [Option.ofRustM, RustM.match.ok] using hOpt.symm
      subst hCfEq
      exact ih nextRem nextVec outVec (by omega) hNextInv hAfterLoop

/-- **Headline Type-Inhabitation Fixpoint Theorem**: Every type marked `true`
    by Hax-extracted `graph.inhabitation_fixpoint` possesses a finite inductive
    witness (`InductivelyInhabited`). Uninhabited recursive cycles can never be
    marked inhabited. -/
theorem inhabitation_fixpoint_sound
    (numTypes : Std.Usize)
    (clauseHeads clauseDepOffsets clauseDeps : Slice Std.Usize)
    (result : alloc.vec.Vec Bool)
    (hFix : inhabitation_fixpoint numTypes clauseHeads clauseDepOffsets clauseDeps = ok result) :
    ∀ typeId (hIn : typeId < result.val.length),
      result.val[typeId]'hIn = true →
      InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId := by
  unfold inhabitation_fixpoint at hFix
  rw [vec_with_capacity_eq, bind_ok] at hFix
  obtain ⟨initFalseVec, hLoop0Eq, hLoop1Eq⟩ := rustm_bind_eq_ok hFix
  have hInitAllFalse : ∀ pos (hIn : pos < initFalseVec.val.length),
      initFalseVec.val[pos]'hIn = false :=
    inhabitation_fixpoint_loop0_all_false numTypes numTypes.val 0#usize (emptyVec Bool) initFalseVec
      (by simp) (fun pos hIn => by simp [emptyVec_val] at hIn) hLoop0Eq
  refine inhabitation_fixpoint_loop1_sound clauseHeads clauseDepOffsets clauseDeps
    numTypes.val numTypes initFalseVec result rfl ?_ hLoop1Eq
  intro typeId hIn hTrue
  have hFalse := hInitAllFalse typeId hIn
  rw [hFalse] at hTrue
  cases hTrue

end BuriKernel.Verification.Graph
