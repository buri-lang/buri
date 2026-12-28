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

private theorem all_deps_inhabited_from_sound
    (inhabited : Slice Bool) (clauseDeps : Slice Std.Usize) (endIdx : Std.Usize) :
    ∀ (remaining : Nat) (depIdx : Std.Usize),
      endIdx.val - depIdx.val = remaining →
      all_deps_inhabited_from inhabited clauseDeps depIdx endIdx = ok true →
      AllDepsInhabitedSpec inhabited.val clauseDeps.val depIdx.val endIdx.val := by
  intro remaining
  induction remaining with
  | zero =>
    intro depIdx hRem _ depPos hGe hLt
    omega
  | succ prevRem ih =>
    intro depIdx hRem hLoop
    have hLtEnd : depIdx < endIdx := (usize_lt_iff depIdx endIdx).mpr (by omega)
    unfold all_deps_inhabited_from at hLoop
    simp only [hLtEnd, ↓reduceIte] at hLoop
    rcases slice_get_cases clauseDeps depIdx with ⟨hDepIn, hDepGet⟩ | ⟨_, hDepGet⟩
    · rw [hDepGet, bind_ok] at hLoop
      dsimp only at hLoop
      set dep := clauseDeps.val[depIdx.val]'hDepIn
      rcases slice_get_cases inhabited dep with ⟨hTypeIn, hTypeGet⟩ | ⟨_, hTypeGet⟩
      · rw [hTypeGet, bind_ok] at hLoop
        dsimp only at hLoop
        cases hInh : inhabited.val[dep.val]'hTypeIn
        · simp only [hInh, Bool.false_eq_true, ↓reduceIte] at hLoop
          cases ok_bool_inj hLoop
        · simp only [hInh, ↓reduceIte] at hLoop
          rw [saturating_add_usize_eq, bind_ok] at hLoop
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
        cases ok_bool_inj hLoop
    · rw [hDepGet, bind_ok] at hLoop
      dsimp only at hLoop
      cases ok_bool_inj hLoop

/-- **Dependency-Check Soundness Theorem**: Whenever Hax-extracted
    `graph.all_deps_inhabited` returns `ok true`, every dependency slot in
    `[startIdx, endIdx)` points to an in-bounds type currently marked `true`. -/
theorem all_deps_inhabited_sound
    (inhabited : Slice Bool) (clauseDeps : Slice Std.Usize)
    (startIdx endIdx : Std.Usize)
    (hAll : all_deps_inhabited inhabited clauseDeps startIdx endIdx = ok true) :
    AllDepsInhabitedSpec inhabited.val clauseDeps.val startIdx.val endIdx.val :=
  all_deps_inhabited_from_sound inhabited clauseDeps endIdx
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

private theorem inhabitation_step_from_sound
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
      inhabitation_step_from inhabited clauseHeads clauseDepOffsets clauseDeps
        clauseDeps.len clauseIdx accVec accChanged = ok (nextVec, outChanged) →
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
    unfold inhabitation_step_from at hLoop
    rcases slice_get_cases clauseHeads clauseIdx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      dsimp only at hLoop
      rcases Prod.mk.inj (ok_prod_inj hLoop) with ⟨hVecEq, _⟩
      subst hVecEq
      exact ⟨hLen, hMono, hAccInv⟩
  | succ prevRem ih =>
    intro clauseIdx accVec nextVec accChanged outChanged hRem hLen hMono hAccInv hLoop
    have hClauseIn : clauseIdx.val < clauseHeads.val.length := by omega
    unfold inhabitation_step_from at hLoop
    rcases slice_get_cases clauseHeads clauseIdx with ⟨hInC, hGetC⟩ | ⟨_, _⟩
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
      obtain ⟨allOk, hAllEq, hAfterAll⟩ := rustm_bind_eq_ok hLoop
      cases allOk with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte, bind_ok] at hAfterAll
        exact ih nextIdx accVec nextVec accChanged outChanged (by omega)
          hLen hMono hAccInv hAfterAll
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
        obtain ⟨⟨next1Vec, changed1⟩, hInnerEq, hAfterStep⟩ := rustm_bind_eq_ok hAfterAll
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
        simp only [hBackId] at hAfterMark
        rcases Prod.mk.inj (ok_prod_inj hAfterMark) with ⟨hV, hC⟩
        subst hV; subst hC
        exact ih nextIdx updatedSlice nextVec (accChanged || flipped) outChanged (by omega)
          hUpdLen' hNextMono hNextInv hAfterStep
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
  exact inhabitation_step_from_sound inhabited clauseHeads clauseDepOffsets clauseDeps hInvIn
    clauseHeads.val.length 0#usize initVec nextVec false changed (by simp)
    (by simp [hInitVal])
    (fun typeId hIn hInInit hTrue => by simpa [hInitVal] using hTrue)
    (fun typeId hIn hTrue => hInvIn typeId (by simpa [hInitVal] using hIn)
      (by simpa [hInitVal] using hTrue))
    hStep

private theorem fill_false_vec_all_false :
    ∀ (remNat : Nat) (remaining : Std.Usize) (accVec outVec : alloc.vec.Vec Bool),
      remaining.val = remNat →
      (∀ pos (hIn : pos < accVec.val.length), accVec.val[pos]'hIn = false) →
      fill_false_vec accVec remaining = ok outVec →
      ∀ pos (hIn : pos < outVec.val.length), outVec.val[pos]'hIn = false := by
  intro remNat
  induction remNat with
  | zero =>
    intro remaining accVec outVec hRem hAllFalse hLoop
    have hZero : remaining = 0#usize := UScalar.eq_of_val_eq (by simpa using hRem)
    unfold fill_false_vec at hLoop
    simp only [hZero, ↓reduceIte] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq; exact hAllFalse
  | succ prevRem ih =>
    intro remaining accVec outVec hRem hAllFalse hLoop
    have hNeZero : remaining ≠ 0#usize := by
      intro hZ; subst hZ; simp at hRem
    unfold fill_false_vec at hLoop
    simp only [hNeZero, ↓reduceIte] at hLoop
    obtain ⟨pushedVec, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hLoop
    have hPushVal : pushedVec.val = accVec.val ++ [false] :=
      (vec_push_succeeds accVec false).ofOk pushedVec hPushEq
    obtain ⟨nextRem, hSubEq, hNextRemVal⟩ := saturating_sub_one_val remaining hNeZero
    rw [hSubEq, bind_ok] at hAfterPush
    refine ih nextRem pushedVec outVec (by omega) ?_ hAfterPush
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

private theorem inhabitation_fixpoint_loop_sound
    (clauseHeads clauseDepOffsets clauseDeps : Slice Std.Usize) :
    ∀ (remNat : Nat) (remaining : Std.Usize) (curVec outVec : alloc.vec.Vec Bool),
      remaining.val = remNat →
      (∀ typeId (hIn : typeId < curVec.val.length),
        curVec.val[typeId]'hIn = true →
        InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId) →
      inhabitation_fixpoint_loop curVec clauseHeads clauseDepOffsets clauseDeps remaining = ok outVec →
      ∀ typeId (hIn : typeId < outVec.val.length),
        outVec.val[typeId]'hIn = true →
        InductivelyInhabited clauseHeads.val clauseDepOffsets.val clauseDeps.val typeId := by
  intro remNat
  induction remNat with
  | zero =>
    intro remaining curVec outVec hRem hInv hLoop
    have hZero : remaining = 0#usize := UScalar.eq_of_val_eq (by simpa using hRem)
    unfold inhabitation_fixpoint_loop at hLoop
    simp only [hZero, ↓reduceIte] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq; exact hInv
  | succ prevRem ih =>
    intro remaining curVec outVec hRem hInv hLoop
    have hNeZero : remaining ≠ 0#usize := by
      intro hZ; subst hZ; simp at hRem
    unfold inhabitation_fixpoint_loop at hLoop
    simp only [hNeZero, ↓reduceIte] at hLoop
    rw [vec_deref_eq, bind_ok] at hLoop
    obtain ⟨⟨nextVec, changed⟩, hStepEq, hAfterStep⟩ := rustm_bind_eq_ok hLoop
    have ⟨_, _, hNextInv⟩ :=
      inhabitation_step_sound (vecAsSlice curVec) clauseHeads clauseDepOffsets clauseDeps
        nextVec changed (by simpa [vecAsSlice_val] using hInv) hStepEq
    cases changed with
    | false =>
      change ok nextVec = ok outVec at hAfterStep
      have hEq := ok_vec_bool_inj hAfterStep
      subst hEq; exact hNextInv
    | true =>
      change (do
        let i ← core.num.Usize.saturating_sub remaining 1#usize
        inhabitation_fixpoint_loop nextVec clauseHeads clauseDepOffsets clauseDeps i) =
        ok outVec at hAfterStep
      obtain ⟨nextRem, hSubEq, hNextRemVal⟩ := saturating_sub_one_val remaining hNeZero
      rw [hSubEq, bind_ok] at hAfterStep
      exact ih nextRem nextVec outVec (by omega) hNextInv hAfterStep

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
  obtain ⟨initFalseVec, hFillEq, hLoopEq⟩ := rustm_bind_eq_ok hFix
  have hInitAllFalse : ∀ pos (hIn : pos < initFalseVec.val.length),
      initFalseVec.val[pos]'hIn = false :=
    fill_false_vec_all_false numTypes.val numTypes (emptyVec Bool) initFalseVec
      rfl (fun pos hIn => by simp [emptyVec_val] at hIn) hFillEq
  refine inhabitation_fixpoint_loop_sound clauseHeads clauseDepOffsets clauseDeps
    numTypes.val numTypes initFalseVec result rfl ?_ hLoopEq
  intro typeId hIn hTrue
  have hFalse := hInitAllFalse typeId hIn
  rw [hFalse] at hTrue
  cases hTrue

private theorem mark_edge_range_loop_sound
    (adjTargets : Slice Std.Usize) (endIdx sentinel : Std.Usize) :
    ∀ (rem : Nat) (nextSlice updated : Slice Bool) (accChanged outChanged : Bool) (edgeIdx : Std.Usize),
      endIdx.val - edgeIdx.val = rem →
      sentinel.val = nextSlice.val.length →
      mark_edge_range_loop nextSlice adjTargets endIdx sentinel accChanged edgeIdx =
        ok (outChanged, updated) →
      updated.val.length = nextSlice.val.length ∧
      (∀ pos (hPos : pos < nextSlice.val.length) (hPosUpd : pos < updated.val.length),
        nextSlice.val[pos]'hPos = true → updated.val[pos]'hPosUpd = true) ∧
      (∀ eIdx, edgeIdx.val ≤ eIdx → eIdx < endIdx.val →
        ∀ (hE : eIdx < adjTargets.val.length)
          (hT : (adjTargets.val[eIdx]'hE).val < updated.val.length),
          updated.val[(adjTargets.val[eIdx]'hE).val]'hT = true) ∧
      (∀ pos (hPos : pos < updated.val.length),
        updated.val[pos]'hPos = true →
        (∃ (hOld : pos < nextSlice.val.length), nextSlice.val[pos]'hOld = true) ∨
        (∃ (eIdx : Nat) (hE : eIdx < adjTargets.val.length),
          edgeIdx.val ≤ eIdx ∧ eIdx < endIdx.val ∧ (adjTargets.val[eIdx]'hE).val = pos)) := by
  intro rem
  induction rem with
  | zero =>
    intro nextSlice updated accChanged outChanged edgeIdx hRem hSent hLoop
    unfold mark_edge_range_loop at hLoop
    rw [loop] at hLoop
    unfold mark_edge_range_loop.body at hLoop
    dsimp only at hLoop
    have hNotLt : ¬ (edgeIdx < endIdx) := by
      rw [usize_lt_iff]; omega
    simp only [hNotLt, ↓reduceIte, bind_ok] at hLoop
    rcases Prod.mk.inj (ok_prod_inj hLoop) with ⟨_, hSliceEq⟩
    subst hSliceEq
    refine ⟨rfl, fun _ _ _ h => h, fun _ hGe hLt => by omega, ?_⟩
    intro pos hPos hTrue
    exact Or.inl ⟨hPos, hTrue⟩
  | succ prevRem ih =>
    intro nextSlice updated accChanged outChanged edgeIdx hRem hSent hLoop
    have hLtEnd : edgeIdx < endIdx := (usize_lt_iff edgeIdx endIdx).mpr (by omega)
    unfold mark_edge_range_loop at hLoop
    rw [loop] at hLoop
    unfold mark_edge_range_loop.body at hLoop
    dsimp only at hLoop
    simp only [hLtEnd, ↓reduceIte] at hLoop
    obtain ⟨r, hBodyEq, hAfterBody⟩ := rustm_bind_eq_ok hLoop
    obtain ⟨target, hTargetEq, hTargetVal⟩ :=
      slice_get_usize_or_spec adjTargets edgeIdx sentinel
    rw [hTargetEq, bind_ok] at hBodyEq
    obtain ⟨⟨flipped, next1⟩, hMarkEq, hAfterMark⟩ := rustm_bind_eq_ok hBodyEq
    have ⟨hLen1, hMono1, hSetTarget, hOther1, _⟩ :=
      mark_bool_slot_sound nextSlice target flipped next1 hMarkEq
    change (do
      let edge_idx1 ← core.num.Usize.saturating_add edgeIdx 1#usize
      ok (ControlFlow.cont (next1, accChanged || flipped, edge_idx1))) = ok r at hAfterMark
    rw [saturating_add_usize_eq, bind_ok] at hAfterMark
    have hREq : ControlFlow.cont (next1, accChanged || flipped, UScalar.saturating_add edgeIdx 1#usize) = r := by
      have hOpt := congrArg Option.ofRustM hAfterMark
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    subst hREq
    dsimp only at hAfterBody
    have hEdgeLtMax : edgeIdx.val < Usize.max := by
      have hEndLe := endIdx.hBounds
      have hMax := usize_max_eq_pow
      omega
    have hNextIdxVal : (UScalar.saturating_add edgeIdx 1#usize).val = edgeIdx.val + 1 :=
      saturating_add_one_val edgeIdx hEdgeLtMax
    have ⟨hLenOut, hMonoOut, hMarkedOut, hSoundOut⟩ :=
      ih next1 updated (accChanged || flipped) outChanged (UScalar.saturating_add edgeIdx 1#usize)
        (by omega) (by omega) hAfterBody
    refine ⟨hLenOut.trans hLen1, ?_, ?_, ?_⟩
    · intro pos hPos hPosUpd hTrue
      have hPos1 : pos < next1.val.length := by omega
      exact hMonoOut pos hPos1 hPosUpd (hMono1 pos hPos hPos1 hTrue)
    · intro eIdx hGe hLt hE hT
      by_cases hEq : eIdx = edgeIdx.val
      · subst hEq
        have hTargetIsElem : target.val = (adjTargets.val[edgeIdx.val]'hE).val := by
          simpa [sliceGetUsizeOrPure, hE] using hTargetVal
        have hT1 : target.val < next1.val.length := by omega
        have hMarkedHere : next1.val[target.val]'hT1 = true := hSetTarget hT1
        have hMarkedUpd := hMonoOut target.val hT1 (by omega) hMarkedHere
        simpa [hTargetIsElem] using hMarkedUpd
      · exact hMarkedOut eIdx (by omega) hLt hE hT
    · intro pos hPos hTrue
      rcases hSoundOut pos hPos hTrue with ⟨hPos1, hTrue1⟩ | ⟨eIdx, hE, hGe, hLt, hEqPos⟩
      · by_cases hEqT : pos = target.val
        · by_cases hEIn : edgeIdx.val < adjTargets.val.length
          · right
            refine ⟨edgeIdx.val, hEIn, Nat.le_refl _, by omega, ?_⟩
            have hTVal : target.val = (adjTargets.val[edgeIdx.val]'hEIn).val := by
              simpa [sliceGetUsizeOrPure, hEIn] using hTargetVal
            omega
          · have hTVal : target.val = sentinel.val := by
              simpa [sliceGetUsizeOrPure, hEIn] using hTargetVal
            omega
        · left
          have hOldIn : pos < nextSlice.val.length := by omega
          have hSame := hOther1 pos hOldIn hPos1 hEqT
          exact ⟨hOldIn, by simpa [hSame] using hTrue1⟩
      · right
        exact ⟨eIdx, hE, by omega, hLt, hEqPos⟩

/-- **CSR Edge-Range Marking Soundness & Monotonicity Theorem**: Hax-extracted
    `graph.mark_edge_range` preserves slice length, is monotone, marks every
    in-bounds target in `adjTargets[startIdx..endIdx]`, and never marks any
    node that was neither previously marked nor a target in `[startIdx, endIdx)`. -/
theorem mark_edge_range_sound
    (nextSlice : Slice Bool) (adjTargets : Slice Std.Usize) (startIdx endIdx : Std.Usize)
    (changed : Bool) (updated : Slice Bool)
    (hMark : mark_edge_range nextSlice adjTargets startIdx endIdx = ok (changed, updated)) :
    updated.val.length = nextSlice.val.length ∧
    (∀ pos (hPos : pos < nextSlice.val.length) (hPosUpd : pos < updated.val.length),
      nextSlice.val[pos]'hPos = true → updated.val[pos]'hPosUpd = true) ∧
    (∀ eIdx, startIdx.val ≤ eIdx → eIdx < endIdx.val →
      ∀ (hE : eIdx < adjTargets.val.length)
        (hT : (adjTargets.val[eIdx]'hE).val < updated.val.length),
        updated.val[(adjTargets.val[eIdx]'hE).val]'hT = true) ∧
    (∀ pos (hPos : pos < updated.val.length),
      updated.val[pos]'hPos = true →
      (∃ (hOld : pos < nextSlice.val.length), nextSlice.val[pos]'hOld = true) ∨
      (∃ (eIdx : Nat) (hE : eIdx < adjTargets.val.length),
        startIdx.val ≤ eIdx ∧ eIdx < endIdx.val ∧ (adjTargets.val[eIdx]'hE).val = pos)) := by
  unfold mark_edge_range core.slice.Slice.len rust_primitives.slice.slice_length at hMark
  simp only [bind_ok] at hMark
  exact mark_edge_range_loop_sound adjTargets endIdx nextSlice.len
    (endIdx.val - startIdx.val) nextSlice updated false changed startIdx
    rfl (by simp [Slice.len]) hMark

private theorem reach_step_loop_sound
    (reached : Slice Bool) (adjOffsets adjTargets : Slice Std.Usize) :
    ∀ (rem : Nat) (node : Std.Usize) (accVec nextVec : alloc.vec.Vec Bool)
      (accChanged outChanged : Bool),
      reached.val.length - node.val = rem →
      accVec.val.length = reached.val.length →
      (∀ pos (hPos : pos < accVec.val.length),
        accVec.val[pos]'hPos = true →
        (∃ (hOld : pos < reached.val.length), reached.val[pos]'hOld = true) ∨
        (∃ (src : Nat) (hSrc : src < reached.val.length),
          reached.val[src]'hSrc = true ∧ HasCsrEdge adjOffsets.val adjTargets.val src pos)) →
      reach_step_loop node reached adjOffsets adjTargets accVec adjTargets.len accChanged =
        ok (nextVec, outChanged) →
      nextVec.val.length = reached.val.length ∧
      (∀ pos (hPosAcc : pos < accVec.val.length) (hPosNext : pos < nextVec.val.length),
        accVec.val[pos]'hPosAcc = true → nextVec.val[pos]'hPosNext = true) ∧
      (∀ pos (hPos : pos < nextVec.val.length),
        nextVec.val[pos]'hPos = true →
        (∃ (hOld : pos < reached.val.length), reached.val[pos]'hOld = true) ∨
        (∃ (src : Nat) (hSrc : src < reached.val.length),
          reached.val[src]'hSrc = true ∧ HasCsrEdge adjOffsets.val adjTargets.val src pos)) ∧
      (∀ src (hSrc : src < reached.val.length),
        node.val ≤ src →
        reached.val[src]'hSrc = true →
        ∀ dst (hDst : dst < nextVec.val.length),
          HasCsrEdge adjOffsets.val adjTargets.val src dst →
          nextVec.val[dst]'hDst = true) := by
  intro rem
  induction rem with
  | zero =>
    intro node accVec nextVec accChanged outChanged hRem hLen hSound hLoop
    unfold reach_step_loop at hLoop
    rw [loop] at hLoop
    unfold reach_step_loop.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases reached node with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      simp only [bind_ok] at hLoop
      rcases Prod.mk.inj (ok_prod_inj hLoop) with ⟨hVecEq, _⟩
      subst hVecEq
      exact ⟨hLen, fun _ _ _ h => h, hSound, fun src hSrc hGe => by omega⟩
  | succ prevRem ih =>
    intro node accVec nextVec accChanged outChanged hRem hLen hSound hLoop
    have hNodeIn : node.val < reached.val.length := by omega
    have hNodeLtMax : node.val < Usize.max := by
      have hRLen := reached.property; omega
    have hNextNodeVal : (UScalar.saturating_add node 1#usize).val = node.val + 1 :=
      saturating_add_one_val node hNodeLtMax
    unfold reach_step_loop at hLoop
    rw [loop] at hLoop
    unfold reach_step_loop.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases reached node with ⟨hInN, hGetN⟩ | ⟨hOutN, _⟩
    · obtain ⟨r, hBodyEq, hAfterBody⟩ := rustm_bind_eq_ok hLoop
      rw [hGetN, bind_ok] at hBodyEq
      dsimp only at hBodyEq
      cases hReached : reached.val[node.val]'hInN
      · simp only [hReached, Bool.false_eq_true, ↓reduceIte, bind_ok] at hBodyEq
        change (do
          let node1 ← core.num.Usize.saturating_add node 1#usize
          ok (ControlFlow.cont (node1, accVec, accChanged))) = ok r at hBodyEq
        rw [saturating_add_usize_eq, bind_ok] at hBodyEq
        have hREq : ControlFlow.cont (UScalar.saturating_add node 1#usize, accVec, accChanged) = r := by
          have hOpt := congrArg Option.ofRustM hBodyEq
          simpa [Option.ofRustM, RustM.match.ok] using hOpt
        subst hREq
        dsimp only at hAfterBody
        have ⟨hLenOut, hMonoOut, hSoundOut, hCompOut⟩ :=
          ih (UScalar.saturating_add node 1#usize) accVec nextVec accChanged outChanged
            (by omega) hLen hSound hAfterBody
        refine ⟨hLenOut, hMonoOut, hSoundOut, ?_⟩
        intro src hSrc hGe hSrcTrue dst hDst hEdge
        by_cases hEq : src = node.val
        · subst hEq; rw [hReached] at hSrcTrue; cases hSrcTrue
        · exact hCompOut src hSrc (by omega) hSrcTrue dst hDst hEdge
      · simp only [hReached, ↓reduceIte] at hBodyEq
        obtain ⟨⟨next1, changed1⟩, hInnerEq, hAfterInner⟩ := rustm_bind_eq_ok hBodyEq
        obtain ⟨startIdx, hStartEq, hStartVal⟩ :=
          slice_get_usize_or_spec adjOffsets node adjTargets.len
        rw [hStartEq, bind_ok, saturating_add_usize_eq, bind_ok] at hInnerEq
        obtain ⟨endIdx, hEndEq, hEndVal⟩ :=
          slice_get_usize_or_spec adjOffsets (UScalar.saturating_add node 1#usize) adjTargets.len
        rw [hEndEq, bind_ok] at hInnerEq
        obtain ⟨⟨derefSlice, derefBack⟩, hDerefEq, hAfterDeref⟩ := rustm_bind_eq_ok hInnerEq
        have hDerefSpec : derefSlice = vecAsSlice accVec ∧
            (∀ u : Slice Bool, derefBack u = u) := by
          have hEq := hDerefEq.symm.trans (vec_deref_mut_eq accVec)
          rcases Prod.mk.inj (ok_prod_inj hEq) with ⟨hS, hB⟩
          exact ⟨hS, fun u => congrFun hB u⟩
        rcases hDerefSpec with ⟨hDerefSliceEq, hBackId⟩
        obtain ⟨⟨flipped, updatedSlice⟩, hMarkEq, hAfterMark⟩ := rustm_bind_eq_ok hAfterDeref
        rw [hDerefSliceEq] at hMarkEq
        have ⟨hUpdLen, hUpdMono, hUpdMarked, hUpdSound⟩ :=
          mark_edge_range_sound (vecAsSlice accVec) adjTargets startIdx endIdx flipped updatedSlice hMarkEq
        simp only [hBackId] at hAfterMark
        rcases Prod.mk.inj (ok_prod_inj hAfterMark) with ⟨hNext1Eq, hCh1Eq⟩
        subst hNext1Eq; subst hCh1Eq
        change (do
          let node1 ← core.num.Usize.saturating_add node 1#usize
          ok (ControlFlow.cont (node1, updatedSlice, accChanged || flipped))) = ok r at hAfterInner
        rw [saturating_add_usize_eq, bind_ok] at hAfterInner
        have hREq : (ControlFlow.cont (UScalar.saturating_add node 1#usize,
            updatedSlice, accChanged || flipped) :
            ControlFlow (Std.Usize × alloc.vec.Vec Bool × Bool) (alloc.vec.Vec Bool × Bool)) = r := by
          have hOpt := congrArg Option.ofRustM hAfterInner
          simpa [Option.ofRustM, RustM.match.ok] using hOpt
        subst hREq
        dsimp only at hAfterBody
        have hTargetsLen : adjTargets.len.val = adjTargets.val.length := by simp [Slice.len]
        have hStartNat : startIdx.val = sliceGetUsizeOrPure adjOffsets.val node.val adjTargets.val.length := by
          simpa [hTargetsLen] using hStartVal
        have hEndNat : endIdx.val = sliceGetUsizeOrPure adjOffsets.val (node.val + 1) adjTargets.val.length := by
          simpa [hTargetsLen, hNextNodeVal] using hEndVal
        have hUpdLen' : updatedSlice.val.length = reached.val.length := by
          simpa [vecAsSlice_val, hLen] using hUpdLen
        have hNextSound : ∀ pos (hPos : pos < updatedSlice.val.length),
            updatedSlice.val[pos]'hPos = true →
            (∃ (hOld : pos < reached.val.length), reached.val[pos]'hOld = true) ∨
            (∃ (src : Nat) (hSrc : src < reached.val.length),
              reached.val[src]'hSrc = true ∧ HasCsrEdge adjOffsets.val adjTargets.val src pos) := by
          intro pos hPos hTrue
          rcases hUpdSound pos hPos hTrue with ⟨hOldAcc, hAccTrue⟩ | ⟨eIdx, hE, hGe, hLt, hEqPos⟩
          · have hOldAcc' : pos < accVec.val.length := by simpa [vecAsSlice_val] using hOldAcc
            exact hSound pos hOldAcc' (by simpa [vecAsSlice_val] using hAccTrue)
          · right
            refine ⟨node.val, hInN, hReached, eIdx, hE, by omega, by omega, hEqPos⟩
        have ⟨hLenOut, hMonoFromUpd, hSoundOut, hCompOut⟩ :=
          ih (UScalar.saturating_add node 1#usize) updatedSlice nextVec (accChanged || flipped)
            outChanged (by omega) hUpdLen' hNextSound hAfterBody
        refine ⟨hLenOut, ?_, hSoundOut, ?_⟩
        · intro pos hPosAcc hPosNext hAccTrue
          have hPosUpd : pos < updatedSlice.val.length := by omega
          exact hMonoFromUpd pos hPosUpd hPosNext
            (hUpdMono pos (by simpa [vecAsSlice_val] using hPosAcc) hPosUpd
              (by simpa [vecAsSlice_val] using hAccTrue))
        · intro src hSrc hGe hSrcTrue dst hDst hEdge
          by_cases hEq : src = node.val
          · subst hEq
            rcases hEdge with ⟨eIdx, hE, hGeE, hLtE, hTargetEq⟩
            have hDstUpd : (adjTargets.val[eIdx]'hE).val < updatedSlice.val.length := by omega
            have hMarkedHere := hUpdMarked eIdx (by omega) (by omega) hE hDstUpd
            have hMarkedDst : updatedSlice.val[dst]'(by omega) = true := by
              simpa [hTargetEq] using hMarkedHere
            exact hMonoFromUpd dst (by omega) hDst hMarkedDst
          · exact hCompOut src hSrc (by omega) hSrcTrue dst hDst hEdge
    · omega

/-- **CSR Reachability Step Soundness, Monotonicity & One-Step Completeness Theorem**:
    One pass of Hax-extracted `graph.reach_step` preserves length, is monotone
    (every previously visited node remains visited), only marks nodes that were
    previously visited or are direct CSR outgoing neighbors of a previously
    visited node, and marks every in-bounds direct CSR neighbor of every
    previously visited node. -/
theorem reach_step_sound
    (reached : Slice Bool) (adjOffsets adjTargets : Slice Std.Usize)
    (nextVec : alloc.vec.Vec Bool) (changed : Bool)
    (hStep : reach_step reached adjOffsets adjTargets = ok (nextVec, changed)) :
    nextVec.val.length = reached.val.length ∧
    (∀ pos (hPos : pos < reached.val.length) (hPosNext : pos < nextVec.val.length),
      reached.val[pos]'hPos = true → nextVec.val[pos]'hPosNext = true) ∧
    (∀ pos (hPos : pos < nextVec.val.length),
      nextVec.val[pos]'hPos = true →
      (∃ (hOld : pos < reached.val.length), reached.val[pos]'hOld = true) ∨
      (∃ (src : Nat) (hSrc : src < reached.val.length),
        reached.val[src]'hSrc = true ∧ HasCsrEdge adjOffsets.val adjTargets.val src pos)) ∧
    (∀ src (hSrc : src < reached.val.length),
      reached.val[src]'hSrc = true →
      ∀ dst (hDst : dst < nextVec.val.length),
        HasCsrEdge adjOffsets.val adjTargets.val src dst →
        nextVec.val[dst]'hDst = true) := by
  unfold reach_step at hStep
  obtain ⟨initVec, hToVecEq, hInitVal⟩ := slice_to_vec_bool_val reached
  rw [hToVecEq, bind_ok] at hStep
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hStep
  simp only [bind_ok] at hStep
  have ⟨hLen, hMono, hSound, hComp⟩ :=
    reach_step_loop_sound reached adjOffsets adjTargets reached.val.length 0#usize
      initVec nextVec false changed (by simp) (by simp [hInitVal])
      (fun pos hPos hTrue => Or.inl ⟨by simpa [hInitVal] using hPos, by simpa [hInitVal] using hTrue⟩)
      hStep
  refine ⟨hLen, ?_, hSound, fun src hSrc hTrue dst hDst hEdge => hComp src hSrc (Nat.zero_le _) hTrue dst hDst hEdge⟩
  intro pos hPos hPosNext hTrue
  exact hMono pos (by simpa [hInitVal] using hPos) hPosNext (by simpa [hInitVal] using hTrue)

private theorem reach_from_loop0_sound (numNodes : Std.Usize) :
    ∀ (rem : Nat) (accVec outVec : alloc.vec.Vec Bool) (fillIdx : Std.Usize),
      fillIdx.val ≤ numNodes.val →
      numNodes.val - fillIdx.val = rem →
      accVec.val.length = fillIdx.val →
      (∀ pos (hPos : pos < accVec.val.length), accVec.val[pos]'hPos = false) →
      reach_from_loop0 numNodes accVec fillIdx = ok outVec →
      outVec.val.length = numNodes.val ∧
      (∀ pos (hPos : pos < outVec.val.length), outVec.val[pos]'hPos = false) := by
  intro rem
  induction rem with
  | zero =>
    intro accVec outVec fillIdx hLe hRem hLen hAllFalse hLoop
    unfold reach_from_loop0 at hLoop
    rw [loop] at hLoop
    unfold reach_from_loop0.body at hLoop
    dsimp only at hLoop
    have hNotLt : ¬ (fillIdx < numNodes) := by
      rw [usize_lt_iff]; omega
    simp only [hNotLt, ↓reduceIte, bind_ok] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq
    exact ⟨by omega, hAllFalse⟩
  | succ prevRem ih =>
    intro accVec outVec fillIdx hLe hRem hLen hAllFalse hLoop
    have hLt : fillIdx < numNodes := (usize_lt_iff fillIdx numNodes).mpr (by omega)
    unfold reach_from_loop0 at hLoop
    rw [loop] at hLoop
    unfold reach_from_loop0.body at hLoop
    dsimp only at hLoop
    simp only [hLt, ↓reduceIte] at hLoop
    obtain ⟨r, hBodyEq, hAfterBody⟩ := rustm_bind_eq_ok hLoop
    obtain ⟨pushedVec, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hBodyEq
    have hPushVal : pushedVec.val = accVec.val ++ [false] :=
      (vec_push_succeeds accVec false).ofOk pushedVec hPushEq
    rw [saturating_add_usize_eq, bind_ok] at hAfterPush
    have hREq : ControlFlow.cont (pushedVec, UScalar.saturating_add fillIdx 1#usize) = r := by
      have hOpt := congrArg Option.ofRustM hAfterPush
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    subst hREq
    dsimp only at hAfterBody
    have hFillLtMax : fillIdx.val < Usize.max := by
      have hNumLe := numNodes.hBounds
      have hMax := usize_max_eq_pow
      omega
    have hNextVal : (UScalar.saturating_add fillIdx 1#usize).val = fillIdx.val + 1 :=
      saturating_add_one_val fillIdx hFillLtMax
    refine ih pushedVec outVec (UScalar.saturating_add fillIdx 1#usize)
      (by omega) (by omega) (by simp [hPushVal, hLen, hNextVal]) ?_ hAfterBody
    intro pos hPos
    have hInApp : pos < (accVec.val ++ [false]).length := by simpa [hPushVal] using hPos
    have hElemEq : pushedVec.val[pos]'hPos = (accVec.val ++ [false])[pos]'hInApp := by
      simp [hPushVal]
    rw [hElemEq]
    by_cases hOld : pos < accVec.val.length
    · rw [List.getElem_append_left hOld]
      exact hAllFalse pos hOld
    · have hEqLen : pos = accVec.val.length := by simp at hInApp; omega
      subst hEqLen; simp

private theorem reach_from_loop1_sound (roots : Slice Std.Usize) :
    ∀ (rem : Nat) (rootIdx : Std.Usize) (accVec outVec : alloc.vec.Vec Bool),
      roots.val.length - rootIdx.val = rem →
      (∀ pos (hPos : pos < accVec.val.length),
        accVec.val[pos]'hPos = true → ∃ r ∈ roots.val, r.val = pos) →
      reach_from_loop1 rootIdx roots accVec = ok outVec →
      outVec.val.length = accVec.val.length ∧
      (∀ pos (hPosAcc : pos < accVec.val.length) (hPosOut : pos < outVec.val.length),
        accVec.val[pos]'hPosAcc = true → outVec.val[pos]'hPosOut = true) ∧
      (∀ idx (hIdx : idx < roots.val.length),
        rootIdx.val ≤ idx →
        ∀ (hIn : (roots.val[idx]'hIdx).val < outVec.val.length),
          outVec.val[(roots.val[idx]'hIdx).val]'hIn = true) ∧
      (∀ pos (hPos : pos < outVec.val.length),
        outVec.val[pos]'hPos = true → ∃ r ∈ roots.val, r.val = pos) := by
  intro rem
  induction rem with
  | zero =>
    intro rootIdx accVec outVec hRem hOnlyRoots hLoop
    unfold reach_from_loop1 at hLoop
    rw [loop] at hLoop
    unfold reach_from_loop1.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases roots rootIdx with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hLoop
      simp only [bind_ok] at hLoop
      have hEq := ok_vec_bool_inj hLoop
      subst hEq
      exact ⟨rfl, fun _ _ _ h => h, fun idx hIdx hGe => by omega, hOnlyRoots⟩
  | succ prevRem ih =>
    intro rootIdx accVec outVec hRem hOnlyRoots hLoop
    have hRootIn : rootIdx.val < roots.val.length := by omega
    have hRootLtMax : rootIdx.val < Usize.max := by
      have hRLen := roots.property; omega
    have hNextRootVal : (UScalar.saturating_add rootIdx 1#usize).val = rootIdx.val + 1 :=
      saturating_add_one_val rootIdx hRootLtMax
    unfold reach_from_loop1 at hLoop
    rw [loop] at hLoop
    unfold reach_from_loop1.body at hLoop
    dsimp only at hLoop
    rcases slice_get_cases roots rootIdx with ⟨hInR, hGetR⟩ | ⟨hOutR, _⟩
    · obtain ⟨r, hBodyEq, hAfterBody⟩ := rustm_bind_eq_ok hLoop
      rw [hGetR, bind_ok] at hBodyEq
      dsimp only at hBodyEq
      set root := roots.val[rootIdx.val]'hInR
      obtain ⟨⟨derefSlice, derefBack⟩, hDerefEq, hAfterDeref⟩ := rustm_bind_eq_ok hBodyEq
      have hDerefSpec : derefSlice = vecAsSlice accVec ∧
          (∀ u : Slice Bool, derefBack u = u) := by
        have hEq := hDerefEq.symm.trans (vec_deref_mut_eq accVec)
        rcases Prod.mk.inj (ok_prod_inj hEq) with ⟨hS, hB⟩
        exact ⟨hS, fun u => congrFun hB u⟩
      rcases hDerefSpec with ⟨hDerefSliceEq, hBackId⟩
      obtain ⟨⟨flipped, updatedSlice⟩, hMarkEq, hAfterMark⟩ := rustm_bind_eq_ok hAfterDeref
      rw [hDerefSliceEq] at hMarkEq
      have ⟨hUpdLen, hUpdMono, hUpdSet, hUpdOther, _⟩ :=
        mark_bool_slot_sound (vecAsSlice accVec) root flipped updatedSlice hMarkEq
      change (do
        let root_idx1 ← core.num.Usize.saturating_add rootIdx 1#usize
        ok (ControlFlow.cont (root_idx1, derefBack updatedSlice))) = ok r at hAfterMark
      rw [saturating_add_usize_eq, bind_ok] at hAfterMark
      simp only [hBackId] at hAfterMark
      have hREq : (ControlFlow.cont (UScalar.saturating_add rootIdx 1#usize,
          updatedSlice) :
          ControlFlow (Std.Usize × alloc.vec.Vec Bool) (alloc.vec.Vec Bool)) = r := by
        have hOpt := congrArg Option.ofRustM hAfterMark
        simpa [Option.ofRustM, RustM.match.ok] using hOpt
      subst hREq
      dsimp only at hAfterBody
      have hUpdLen' : updatedSlice.val.length = accVec.val.length := by
        simpa [vecAsSlice_val] using hUpdLen
      have hUpdOnlyRoots : ∀ pos (hPos : pos < updatedSlice.val.length),
          updatedSlice.val[pos]'hPos = true → ∃ r ∈ roots.val, r.val = pos := by
        intro pos hPos hTrue
        by_cases hEqRoot : pos = root.val
        · exact ⟨root, List.getElem_mem hInR, hEqRoot.symm⟩
        · have hPosAcc : pos < accVec.val.length := by omega
          have hSame := hUpdOther pos (by simpa [vecAsSlice_val] using hPosAcc) hPos hEqRoot
          exact hOnlyRoots pos hPosAcc (by simpa [vecAsSlice_val, hSame] using hTrue)
      have ⟨hLenOut, hMonoOut, hMarkedOut, hRootsOut⟩ :=
        ih (UScalar.saturating_add rootIdx 1#usize) updatedSlice outVec
          (by omega) hUpdOnlyRoots hAfterBody
      refine ⟨hLenOut.trans hUpdLen', ?_, ?_, hRootsOut⟩
      · intro pos hPosAcc hPosOut hAccTrue
        have hPosUpd : pos < updatedSlice.val.length := by omega
        exact hMonoOut pos hPosUpd hPosOut
          (hUpdMono pos (by simpa [vecAsSlice_val] using hPosAcc) hPosUpd
            (by simpa [vecAsSlice_val] using hAccTrue))
      · intro idx hIdx hGe hInOut
        by_cases hEqIdx : idx = rootIdx.val
        · subst hEqIdx
          have hRootVal : root.val = (roots.val[rootIdx.val]'hIdx).val := rfl
          have hInUpd : root.val < updatedSlice.val.length := by omega
          exact hMonoOut root.val hInUpd hInOut (hUpdSet hInUpd)
        · exact hMarkedOut idx hIdx (by omega) hInOut
    · omega

private theorem reach_fixpoint_loop_sound
    (adjOffsets adjTargets : Slice Std.Usize) (initial : Nat → Prop) :
    ∀ (remNat : Nat) (remaining : Std.Usize) (curVec outVec : alloc.vec.Vec Bool),
      remaining.val = remNat →
      (∀ node (hIn : node < curVec.val.length),
        curVec.val[node]'hIn = true →
        ReachableFromSet adjOffsets.val adjTargets.val initial node) →
      reach_fixpoint_loop curVec adjOffsets adjTargets remaining = ok outVec →
      outVec.val.length = curVec.val.length ∧
      (∀ pos (hPosCur : pos < curVec.val.length) (hPosOut : pos < outVec.val.length),
        curVec.val[pos]'hPosCur = true → outVec.val[pos]'hPosOut = true) ∧
      (∀ node (hIn : node < outVec.val.length),
        outVec.val[node]'hIn = true →
        ReachableFromSet adjOffsets.val adjTargets.val initial node) := by
  intro remNat
  induction remNat with
  | zero =>
    intro remaining curVec outVec hRem hInv hLoop
    have hZero : remaining = 0#usize := UScalar.eq_of_val_eq (by simpa using hRem)
    unfold reach_fixpoint_loop at hLoop
    simp only [hZero, ↓reduceIte] at hLoop
    have hEq := ok_vec_bool_inj hLoop
    subst hEq
    exact ⟨rfl, fun _ _ _ h => h, hInv⟩
  | succ prevRem ih =>
    intro remaining curVec outVec hRem hInv hLoop
    have hNeZero : remaining ≠ 0#usize := by
      intro hZ; subst hZ; simp at hRem
    unfold reach_fixpoint_loop at hLoop
    simp only [hNeZero, ↓reduceIte] at hLoop
    rw [vec_deref_eq, bind_ok] at hLoop
    obtain ⟨⟨nextVec, changed⟩, hStepEq, hAfterStep⟩ := rustm_bind_eq_ok hLoop
    have ⟨hNextLen, hNextMono, hNextSound, _⟩ :=
      reach_step_sound (vecAsSlice curVec) adjOffsets adjTargets nextVec changed hStepEq
    have hNextLen' : nextVec.val.length = curVec.val.length := by
      simpa [vecAsSlice_val] using hNextLen
    have hNextInv : ∀ node (hIn : node < nextVec.val.length),
        nextVec.val[node]'hIn = true →
        ReachableFromSet adjOffsets.val adjTargets.val initial node := by
      intro node hIn hTrue
      rcases hNextSound node hIn hTrue with ⟨hOld, hOldTrue⟩ | ⟨src, hSrc, hSrcTrue, hEdge⟩
      · have hOld' : node < curVec.val.length := by simpa [vecAsSlice_val] using hOld
        exact hInv node hOld' (by simpa [vecAsSlice_val] using hOldTrue)
      · have hSrc' : src < curVec.val.length := by simpa [vecAsSlice_val] using hSrc
        exact ReachableFromSet.step
          (hInv src hSrc' (by simpa [vecAsSlice_val] using hSrcTrue))
          hEdge
    cases changed with
    | false =>
      change ok nextVec = ok outVec at hAfterStep
      have hEq := ok_vec_bool_inj hAfterStep
      subst hEq
      refine ⟨hNextLen', ?_, hNextInv⟩
      intro pos hPosCur hPosNext hCurTrue
      exact hNextMono pos (by simpa [vecAsSlice_val] using hPosCur) hPosNext
        (by simpa [vecAsSlice_val] using hCurTrue)
    | true =>
      change (do
        let i ← core.num.Usize.saturating_sub remaining 1#usize
        reach_fixpoint_loop nextVec adjOffsets adjTargets i) = ok outVec at hAfterStep
      obtain ⟨nextRem, hSubEq, hNextRemVal⟩ := saturating_sub_one_val remaining hNeZero
      rw [hSubEq, bind_ok] at hAfterStep
      have ⟨hOutLen, hOutMono, hOutInv⟩ :=
        ih nextRem nextVec outVec (by omega) hNextInv hAfterStep
      refine ⟨hOutLen.trans hNextLen', ?_, hOutInv⟩
      intro pos hPosCur hPosOut hCurTrue
      have hPosNext : pos < nextVec.val.length := by omega
      exact hOutMono pos hPosNext hPosOut
        (hNextMono pos (by simpa [vecAsSlice_val] using hPosCur) hPosNext
          (by simpa [vecAsSlice_val] using hCurTrue))

/-- **Headline CSR Reachability Soundness & Monotonicity Theorem**:
    Whenever Hax-extracted `graph.reach_from` produces `result`:
    1. `result.val.length = numNodes.val`,
    2. Every in-bounds root in `roots` remains marked `true` in `result`
       (monotonicity from the initial visited set), and
    3. Every node marked `true` in `result` is reachable via zero or more CSR
       edges from some root in `roots` (`ReachableFromSet`). -/
theorem reach_from_sound
    (numNodes : Std.Usize) (adjOffsets adjTargets roots : Slice Std.Usize)
    (result : alloc.vec.Vec Bool)
    (hReach : reach_from numNodes adjOffsets adjTargets roots = ok result) :
    result.val.length = numNodes.val ∧
    (∀ root ∈ roots.val, ∀ (hIn : root.val < result.val.length),
      result.val[root.val]'hIn = true) ∧
    (∀ node (hIn : node < result.val.length),
      result.val[node]'hIn = true →
      ReachableFromSet adjOffsets.val adjTargets.val (fun r => ∃ u ∈ roots.val, u.val = r) node) := by
  unfold reach_from at hReach
  rw [vec_with_capacity_eq, bind_ok] at hReach
  obtain ⟨initFalseVec, hFillEq, hAfterFill⟩ := rustm_bind_eq_ok hReach
  have ⟨hFillLen, hFillFalse⟩ :=
    reach_from_loop0_sound numNodes numNodes.val (emptyVec Bool) initFalseVec 0#usize
      (Nat.zero_le _) (by simp) (by simp [emptyVec_val])
      (fun pos hPos => by simp [emptyVec_val] at hPos) hFillEq
  obtain ⟨initRootsVec, hRootsEq, hFixEq⟩ := rustm_bind_eq_ok hAfterFill
  have ⟨hRootsLen, _, hRootsMarked, hOnlyRoots⟩ :=
    reach_from_loop1_sound roots roots.val.length 0#usize initFalseVec initRootsVec
      (by simp)
      (fun pos hPos hTrue => by have := hFillFalse pos hPos; rw [this] at hTrue; cases hTrue)
      hRootsEq
  have ⟨hOutLen, hOutMono, hOutInv⟩ :=
    reach_fixpoint_loop_sound adjOffsets adjTargets (fun r => ∃ u ∈ roots.val, u.val = r)
      numNodes.val numNodes initRootsVec result rfl
      (fun node hIn hTrue => ReachableFromSet.base (hOnlyRoots node hIn hTrue))
      hFixEq
  refine ⟨by omega, ?_, hOutInv⟩
  intro root hMem hIn
  obtain ⟨idx, hIdx, hAt⟩ := List.mem_iff_getElem.mp hMem
  have hInInit : (roots.val[idx]'hIdx).val < initRootsVec.val.length := by rw [hAt]; omega
  have hMarkedInit := hRootsMarked idx hIdx (Nat.zero_le _) hInInit
  have hMarkedOut := hOutMono (roots.val[idx]'hIdx).val hInInit (by rw [hAt]; exact hIn) hMarkedInit
  simpa [hAt] using hMarkedOut

/-!
## CSR Cycle-Detection Soundness & Completeness (`reaches_a_cycle_csr`)
-/

private theorem slice_get_bool_or_spec
    (slice : Slice Bool) (idx : Std.Usize) (fallback : Bool) :
    slice_get_bool_or slice idx fallback =
      ok (if hIn : idx.val < slice.val.length then slice.val[idx.val]'hIn else fallback) := by
  unfold slice_get_bool_or
  rcases slice_get_cases slice idx with ⟨hIn, hSome⟩ | ⟨hGe, hNone⟩
  · rw [hSome, bind_ok]
    simp [hIn]
  · rw [hNone, bind_ok]
    have hNotIn : ¬ (idx.val < slice.val.length) := Nat.not_lt.mpr hGe
    simp [hNotIn]

private theorem all_succs_peeled_loop_sound
    (peeled : Slice Bool) (adjTargets : Slice Std.Usize)
    (endIdx sentinel : Std.Usize) (hSentinel : sentinel.val = peeled.val.length) :
    ∀ (rem : Nat) (edgeIdx : Std.Usize) (okAcc res : Bool),
      endIdx.val - edgeIdx.val = rem →
      all_succs_peeled_loop peeled adjTargets endIdx sentinel edgeIdx okAcc = ok res →
      (res = true ↔ okAcc = true ∧ AllSuccsPeeledSpec peeled.val adjTargets.val edgeIdx.val endIdx.val) := by
  intro rem
  induction rem with
  | zero =>
    intro edgeIdx okAcc res hRem hLoop
    have hGe : endIdx.val ≤ edgeIdx.val := by omega
    have hNotLt : ¬ (edgeIdx < endIdx) := by
      rw [usize_lt_iff]; omega
    unfold all_succs_peeled_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold all_succs_peeled_loop.body at hBody
    dsimp only at hBody
    simp [hNotLt] at hBody
    subst hBody
    have hResEq : okAcc = res := ok_bool_inj hAfter
    subst hResEq
    constructor
    · intro hTrue
      refine ⟨hTrue, fun e hGeE hLtE => by omega⟩
    · intro h; exact h.1
  | succ prevRem ih =>
    intro edgeIdx okAcc res hRem hLoop
    have hLtVal : edgeIdx.val < endIdx.val := by omega
    have hLt : edgeIdx < endIdx := (usize_lt_iff edgeIdx endIdx).mpr hLtVal
    unfold all_succs_peeled_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold all_succs_peeled_loop.body at hBody
    dsimp only at hBody
    cases okAcc with
    | false =>
      simp at hBody
      subst hBody
      have hResEq : false = res := ok_bool_inj hAfter
      subst hResEq
      simp
    | true =>
      simp only [hLt, decide_true, Bool.and_true, ↓reduceIte] at hBody
      obtain ⟨target, hTargetEq, hTargetVal⟩ := slice_get_usize_or_spec adjTargets edgeIdx sentinel
      rw [hTargetEq, bind_ok] at hBody
      rw [slice_get_bool_or_spec, bind_ok] at hBody
      rw [saturating_add_usize_eq, bind_ok] at hBody
      set nextOk : Bool :=
        if hIn : target.val < peeled.val.length then peeled.val[target.val]'hIn else true
      have hREq : (ControlFlow.cont (UScalar.saturating_add edgeIdx 1#usize, nextOk) :
          ControlFlow (Std.Usize × Bool) Bool) = r := by
        have hOpt := congrArg Option.ofRustM hBody
        simpa [Option.ofRustM, RustM.match.ok, nextOk] using hOpt
      subst hREq
      dsimp only at hAfter
      have hNextEdgeVal : (UScalar.saturating_add edgeIdx 1#usize).val = edgeIdx.val + 1 := by
        have hBound : edgeIdx.val < Usize.max := by
          have := endIdx.hBounds
          have hMax := usize_max_eq_pow
          omega
        exact saturating_add_one_val edgeIdx hBound
      have hIh := ih (UScalar.saturating_add edgeIdx 1#usize) nextOk res (by omega) hAfter
      rw [hIh]
      constructor
      · rintro ⟨hNextTrue, hRestSpec⟩
        refine ⟨rfl, ?_⟩
        intro e hGeE hLtE hEIn hDstIn
        by_cases hEq : e = edgeIdx.val
        · subst hEq
          have hTargetAt : target.val = (adjTargets.val[edgeIdx.val]'hEIn).val := by
            simpa [sliceGetUsizeOrPure, hEIn] using hTargetVal
          have hTIn : target.val < peeled.val.length := by rw [hTargetAt]; exact hDstIn
          have hNextEq : nextOk = peeled.val[target.val]'hTIn := by simp [nextOk, hTIn]
          rw [hNextEq] at hNextTrue
          simpa [hTargetAt] using hNextTrue
        · exact hRestSpec e (by omega) hLtE hEIn hDstIn
      · rintro ⟨_, hFullSpec⟩
        refine ⟨?_, fun e hGeE hLtE => hFullSpec e (by omega) hLtE⟩
        by_cases hTIn : target.val < peeled.val.length
        · have hEdgeIn : edgeIdx.val < adjTargets.val.length := by
            by_contra hNotIn
            have hTVal : target.val = sentinel.val := by
              simpa [sliceGetUsizeOrPure, hNotIn] using hTargetVal
            omega
          have hTargetAt : target.val = (adjTargets.val[edgeIdx.val]'hEdgeIn).val := by
            simpa [sliceGetUsizeOrPure, hEdgeIn] using hTargetVal
          have hDstIn : (adjTargets.val[edgeIdx.val]'hEdgeIn).val < peeled.val.length := by
            rw [← hTargetAt]; exact hTIn
          have hPeeled := hFullSpec edgeIdx.val (Nat.le_refl _) hLtVal hEdgeIn hDstIn
          simp only [nextOk, hTIn, ↓reduceDIte]
          simpa [hTargetAt] using hPeeled
        · simp [nextOk, hTIn]

/-- Exact specification of `graph.all_succs_peeled`: returns `ok true` iff
    every in-bounds outgoing edge target in `adjTargets[startIdx..endIdx)` is
    marked `true` in `peeled`. -/
theorem all_succs_peeled_sound
    (peeled : Slice Bool) (adjTargets : Slice Std.Usize)
    (startIdx endIdx : Std.Usize) (res : Bool)
    (hRes : all_succs_peeled peeled adjTargets startIdx endIdx = ok res) :
    res = true ↔ AllSuccsPeeledSpec peeled.val adjTargets.val startIdx.val endIdx.val := by
  unfold all_succs_peeled core.slice.Slice.len rust_primitives.slice.slice_length at hRes
  simp only [bind_ok] at hRes
  have hLoop := all_succs_peeled_loop_sound peeled adjTargets endIdx (Slice.len peeled)
    (by simp [Slice.len]) (endIdx.val - startIdx.val) startIdx true res rfl hRes
  simpa using hLoop

private theorem peel_cycle_step_loop_sound
    (peeled : Slice Bool) (adjOffsets adjTargets : Slice Std.Usize) :
    ∀ (rem : Nat) (node : Std.Usize) (accVec nextVec : alloc.vec.Vec Bool)
      (accChanged outChanged : Bool),
      peeled.val.length - node.val = rem →
      accVec.val.length = peeled.val.length →
      (∀ pos (hPosP : pos < peeled.val.length) (hPosA : pos < accVec.val.length),
        node.val ≤ pos → accVec.val[pos]'hPosA = peeled.val[pos]'hPosP) →
      peel_cycle_step_loop node peeled adjOffsets adjTargets accVec (Slice.len adjTargets) accChanged =
        ok (nextVec, outChanged) →
      nextVec.val.length = peeled.val.length ∧
      (∀ pos (hPosA : pos < accVec.val.length) (hPosN : pos < nextVec.val.length),
        pos < node.val → nextVec.val[pos]'hPosN = accVec.val[pos]'hPosA) ∧
      (∀ pos (hPosP : pos < peeled.val.length) (hPosN : pos < nextVec.val.length),
        node.val ≤ pos →
        (nextVec.val[pos]'hPosN = true ↔
          peeled.val[pos]'hPosP = true ∨
          AllSuccsPeeledSpec peeled.val adjTargets.val
            (sliceGetUsizeOrPure adjOffsets.val pos adjTargets.val.length)
            (sliceGetUsizeOrPure adjOffsets.val (pos + 1) adjTargets.val.length))) ∧
      (outChanged = true ↔
        accChanged = true ∨
        ∃ (pos : Nat) (hPosP : pos < peeled.val.length) (hPosN : pos < nextVec.val.length),
          node.val ≤ pos ∧ peeled.val[pos]'hPosP = false ∧ nextVec.val[pos]'hPosN = true) := by
  intro rem
  induction rem with
  | zero =>
    intro node accVec nextVec accChanged outChanged hRem hLenAcc hTailAcc hLoop
    have hGe : peeled.val.length ≤ node.val := by omega
    unfold peel_cycle_step_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold peel_cycle_step_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases peeled node with ⟨hIn, _⟩ | ⟨_, hNone⟩
    · omega
    · rw [hNone, bind_ok] at hBody
      have hREq : (ControlFlow.done (accVec, accChanged) :
          ControlFlow (Std.Usize × alloc.vec.Vec Bool × Bool) (alloc.vec.Vec Bool × Bool)) = r := by
        have hOpt := congrArg Option.ofRustM hBody
        simpa [Option.ofRustM, RustM.match.ok] using hOpt
      subst hREq
      have hPair := ok_prod_inj hAfter
      rcases Prod.mk.inj hPair with ⟨hVecEq, hChEq⟩
      subst hVecEq; subst hChEq
      refine ⟨hLenAcc, fun _ _ _ _ => rfl, fun pos hPosP _ hGeP => by omega, ?_⟩
      constructor
      · intro h; exact Or.inl h
      · rintro (h | ⟨pos, hPosP, _, hGeP, _, _⟩)
        · exact h
        · omega
  | succ prevRem ih =>
    intro node accVec nextVec accChanged outChanged hRem hLenAcc hTailAcc hLoop
    have hIn : node.val < peeled.val.length := by omega
    unfold peel_cycle_step_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold peel_cycle_step_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases peeled node with ⟨hIn', hSome⟩ | ⟨hGe, _⟩
    · rw [hSome, bind_ok] at hBody
      dsimp only at hBody
      rw [saturating_add_usize_eq, bind_ok] at hBody
      have hNextNodeVal : (UScalar.saturating_add node 1#usize).val = node.val + 1 := by
        have hBound : node.val < Usize.max := by
          have := peeled.property
          omega
        exact saturating_add_one_val node hBound
      cases hNodePeeled : peeled.val[node.val]'hIn' with
      | true =>
        rw [hNodePeeled] at hBody
        simp only [↓reduceIte] at hBody
        have hREq : (ControlFlow.cont (UScalar.saturating_add node 1#usize, accVec, accChanged) :
            ControlFlow (Std.Usize × alloc.vec.Vec Bool × Bool) (alloc.vec.Vec Bool × Bool)) = r := by
          have hOpt := congrArg Option.ofRustM hBody
          simpa [Option.ofRustM, RustM.match.ok] using hOpt
        subst hREq
        dsimp only at hAfter
        have ⟨hLenOut, hPrefOut, hTailOut, hChOut⟩ :=
          ih (UScalar.saturating_add node 1#usize) accVec nextVec accChanged outChanged
            (by omega) hLenAcc
            (fun pos hPosP hPosA hGeP => hTailAcc pos hPosP hPosA (by omega)) hAfter
        refine ⟨hLenOut, fun pos hPosA hPosN hLtP => hPrefOut pos hPosA hPosN (by omega), ?_, ?_⟩
        · intro pos hPosP hPosN hGeP
          by_cases hEq : pos = node.val
          · subst hEq
            have hPosA : node.val < accVec.val.length := by omega
            have hSame := hPrefOut node.val hPosA hPosN (by omega)
            have hAccAt := hTailAcc node.val hPosP hPosA (Nat.le_refl _)
            rw [hSame, hAccAt, hNodePeeled]
            simp
          · exact hTailOut pos hPosP hPosN (by omega)
        · rw [hChOut]
          constructor
          · rintro (h | ⟨pos, hPosP, hPosN, hGeP, hFalse, hTrue⟩)
            · exact Or.inl h
            · exact Or.inr ⟨pos, hPosP, hPosN, by omega, hFalse, hTrue⟩
          · rintro (h | ⟨pos, hPosP, hPosN, hGeP, hFalse, hTrue⟩)
            · exact Or.inl h
            · by_cases hEq : pos = node.val
              · subst hEq; rw [hNodePeeled] at hFalse; cases hFalse
              · exact Or.inr ⟨pos, hPosP, hPosN, by omega, hFalse, hTrue⟩
      | false =>
        rw [hNodePeeled] at hBody
        simp only [Bool.false_eq_true, ↓reduceIte] at hBody
        obtain ⟨startIdx, hStartEq, hStartVal⟩ :=
          slice_get_usize_or_spec adjOffsets node (Slice.len adjTargets)
        rw [hStartEq, bind_ok] at hBody
        obtain ⟨endIdx, hEndEq, hEndVal⟩ :=
          slice_get_usize_or_spec adjOffsets (UScalar.saturating_add node 1#usize) (Slice.len adjTargets)
        rw [hEndEq, bind_ok] at hBody
        obtain ⟨allOk, hAllEq, hAfterAll⟩ := rustm_bind_eq_ok hBody
        have hAllSpec := all_succs_peeled_sound peeled adjTargets startIdx endIdx allOk hAllEq
        have hStartSpecVal : startIdx.val =
            sliceGetUsizeOrPure adjOffsets.val node.val adjTargets.val.length := by
          simpa [Slice.len] using hStartVal
        have hEndSpecVal : endIdx.val =
            sliceGetUsizeOrPure adjOffsets.val (node.val + 1) adjTargets.val.length := by
          simpa [Slice.len, hNextNodeVal] using hEndVal
        cases allOk with
        | false =>
          have hNotAllSpec : ¬ AllSuccsPeeledSpec peeled.val adjTargets.val
              (sliceGetUsizeOrPure adjOffsets.val node.val adjTargets.val.length)
              (sliceGetUsizeOrPure adjOffsets.val (node.val + 1) adjTargets.val.length) := by
            intro hSpec
            have hT := hAllSpec.mpr (by simpa [hStartSpecVal, hEndSpecVal] using hSpec)
            cases hT
          simp only [Bool.false_eq_true, ↓reduceIte] at hAfterAll
          have hREq : (ControlFlow.cont (UScalar.saturating_add node 1#usize, accVec, accChanged) :
              ControlFlow (Std.Usize × alloc.vec.Vec Bool × Bool) (alloc.vec.Vec Bool × Bool)) = r := by
            have hOpt := congrArg Option.ofRustM hAfterAll
            simpa [Option.ofRustM, RustM.match.ok] using hOpt
          subst hREq
          dsimp only at hAfter
          have ⟨hLenOut, hPrefOut, hTailOut, hChOut⟩ :=
            ih (UScalar.saturating_add node 1#usize) accVec nextVec accChanged outChanged
              (by omega) hLenAcc
              (fun pos hPosP hPosA hGeP => hTailAcc pos hPosP hPosA (by omega)) hAfter
          refine ⟨hLenOut, fun pos hPosA hPosN hLtP => hPrefOut pos hPosA hPosN (by omega), ?_, ?_⟩
          · intro pos hPosP hPosN hGeP
            by_cases hEq : pos = node.val
            · subst hEq
              have hPosA : node.val < accVec.val.length := by omega
              have hSame := hPrefOut node.val hPosA hPosN (by omega)
              have hAccAt := hTailAcc node.val hPosP hPosA (Nat.le_refl _)
              rw [hSame, hAccAt, hNodePeeled]
              simp [hNotAllSpec]
            · exact hTailOut pos hPosP hPosN (by omega)
          · rw [hChOut]
            constructor
            · rintro (h | ⟨pos, hPosP, hPosN, hGeP, hFalse, hTrue⟩)
              · exact Or.inl h
              · exact Or.inr ⟨pos, hPosP, hPosN, by omega, hFalse, hTrue⟩
            · rintro (h | ⟨pos, hPosP, hPosN, hGeP, hFalse, hTrue⟩)
              · exact Or.inl h
              · by_cases hEq : pos = node.val
                · subst hEq
                  have hPosA : node.val < accVec.val.length := by omega
                  have hSame := hPrefOut node.val hPosA hPosN (by omega)
                  have hAccAt := hTailAcc node.val hPosP hPosA (Nat.le_refl _)
                  rw [hSame, hAccAt, hNodePeeled] at hTrue
                  cases hTrue
                · exact Or.inr ⟨pos, hPosP, hPosN, by omega, hFalse, hTrue⟩
        | true =>
          have hYesAllSpec : AllSuccsPeeledSpec peeled.val adjTargets.val
              (sliceGetUsizeOrPure adjOffsets.val node.val adjTargets.val.length)
              (sliceGetUsizeOrPure adjOffsets.val (node.val + 1) adjTargets.val.length) := by
            have hT := hAllSpec.mp rfl
            simpa [hStartSpecVal, hEndSpecVal] using hT
          simp only [↓reduceIte] at hAfterAll
          obtain ⟨⟨derefSlice, derefBack⟩, hDerefEq, hAfterDeref⟩ := rustm_bind_eq_ok hAfterAll
          have hDerefSpec : derefSlice = vecAsSlice accVec ∧
              (∀ u : Slice Bool, derefBack u = u) := by
            have hEq := hDerefEq.symm.trans (vec_deref_mut_eq accVec)
            rcases Prod.mk.inj (ok_prod_inj hEq) with ⟨hS, hB⟩
            exact ⟨hS, fun u => congrFun hB u⟩
          rcases hDerefSpec with ⟨hDerefSliceEq, hBackId⟩
          rw [hDerefSliceEq] at hAfterDeref
          obtain ⟨⟨flipped, updatedSlice⟩, hMarkEq, hAfterMark⟩ := rustm_bind_eq_ok hAfterDeref
          have ⟨hUpdLen, _, hUpdSet, hUpdOther, hFlippedIff⟩ :=
            mark_bool_slot_sound (vecAsSlice accVec) node flipped updatedSlice hMarkEq
          have hUpdLen' : updatedSlice.val.length = peeled.val.length := by
            simpa [vecAsSlice_val, hLenAcc] using hUpdLen
          have hNodeInAcc : node.val < (vecAsSlice accVec).val.length := by
            simpa [vecAsSlice_val, hLenAcc] using hIn
          have hAccNodeFalse : (vecAsSlice accVec).val[node.val]'hNodeInAcc = false := by
            simpa [vecAsSlice_val, hNodePeeled] using
              hTailAcc node.val hIn' (by omega) (Nat.le_refl _)
          have hFlippedTrue : flipped = true := hFlippedIff.mpr ⟨hNodeInAcc, hAccNodeFalse⟩
          simp only [hBackId, hFlippedTrue, Bool.or_true] at hAfterMark
          have hREq : (ControlFlow.cont (UScalar.saturating_add node 1#usize, updatedSlice, true) :
              ControlFlow (Std.Usize × alloc.vec.Vec Bool × Bool) (alloc.vec.Vec Bool × Bool)) = r := by
            have hOpt := congrArg Option.ofRustM hAfterMark
            simpa [Option.ofRustM, RustM.match.ok] using hOpt
          subst hREq
          dsimp only at hAfter
          have hUpdTail : ∀ pos (hPosP : pos < peeled.val.length) (hPosU : pos < updatedSlice.val.length),
              (UScalar.saturating_add node 1#usize).val ≤ pos →
              updatedSlice.val[pos]'hPosU = peeled.val[pos]'hPosP := by
            intro pos hPosP hPosU hGeP
            have hNe : pos ≠ node.val := by omega
            have hPosA : pos < accVec.val.length := by omega
            have hSame := hUpdOther pos (by simpa [vecAsSlice_val] using hPosA) hPosU hNe
            rw [hSame]
            simpa [vecAsSlice_val] using hTailAcc pos hPosP hPosA (by omega)
          have ⟨hLenOut, hPrefOut, hTailOut, hChOut⟩ :=
            ih (UScalar.saturating_add node 1#usize) updatedSlice nextVec true outChanged
              (by omega) hUpdLen' hUpdTail hAfter
          have hOutChTrue : outChanged = true := hChOut.mpr (Or.inl rfl)
          refine ⟨hLenOut, ?_, ?_, ?_⟩
          · intro pos hPosA hPosN hLtP
            have hPosU : pos < updatedSlice.val.length := by omega
            have hNe : pos ≠ node.val := by omega
            have hPref := hPrefOut pos hPosU hPosN (by omega)
            have hSame := hUpdOther pos (by simpa [vecAsSlice_val] using hPosA) hPosU hNe
            simpa [vecAsSlice_val, hSame] using hPref
          · intro pos hPosP hPosN hGeP
            by_cases hEq : pos = node.val
            · subst hEq
              have hPosU : node.val < updatedSlice.val.length := by omega
              have hPref := hPrefOut node.val hPosU hPosN (by omega)
              have hSet := hUpdSet hPosU
              rw [hPref, hSet]
              simp [hYesAllSpec]
            · exact hTailOut pos hPosP hPosN (by omega)
          · constructor
            · intro _
              right
              have hPosU : node.val < updatedSlice.val.length := by omega
              have hPosN : node.val < nextVec.val.length := by omega
              have hPref := hPrefOut node.val hPosU hPosN (by omega)
              have hSet := hUpdSet hPosU
              exact ⟨node.val, hIn', hPosN, Nat.le_refl _, hNodePeeled, by rw [hPref, hSet]⟩
            · intro _; exact hOutChTrue
    · omega

/-- **CSR Cycle-Peeling Step Soundness & Exact Characterization Theorem**:
    One pass of Hax-extracted `graph.peel_cycle_step` preserves length, marks
    node `pos` as `true` iff `pos` was already peeled or all its in-bounds CSR
    successors were already peeled, and reports `changed = true` iff at least
    one node flipped from `false` to `true`. -/
theorem peel_cycle_step_sound
    (peeled : Slice Bool) (adjOffsets adjTargets : Slice Std.Usize)
    (nextVec : alloc.vec.Vec Bool) (changed : Bool)
    (hStep : peel_cycle_step peeled adjOffsets adjTargets = ok (nextVec, changed)) :
    nextVec.val.length = peeled.val.length ∧
    (∀ pos (hPosP : pos < peeled.val.length) (hPosN : pos < nextVec.val.length),
      nextVec.val[pos]'hPosN = true ↔
        peeled.val[pos]'hPosP = true ∨
        AllSuccsPeeledSpec peeled.val adjTargets.val
          (sliceGetUsizeOrPure adjOffsets.val pos adjTargets.val.length)
          (sliceGetUsizeOrPure adjOffsets.val (pos + 1) adjTargets.val.length)) ∧
    (changed = true ↔
      ∃ (pos : Nat) (hPosP : pos < peeled.val.length) (hPosN : pos < nextVec.val.length),
        peeled.val[pos]'hPosP = false ∧ nextVec.val[pos]'hPosN = true) := by
  unfold peel_cycle_step at hStep
  obtain ⟨initVec, hToVecEq, hInitVal⟩ := slice_to_vec_bool_val peeled
  rw [hToVecEq, bind_ok] at hStep
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hStep
  simp only [bind_ok] at hStep
  have ⟨hLen, _, hPoint, hCh⟩ :=
    peel_cycle_step_loop_sound peeled adjOffsets adjTargets peeled.val.length 0#usize
      initVec nextVec false changed (by simp) (by simp [hInitVal])
      (fun pos hPosP hPosA _ => by simp [hInitVal]) hStep
  refine ⟨hLen, fun pos hPosP hPosN => hPoint pos hPosP hPosN (Nat.zero_le _), ?_⟩
  rw [hCh]
  simp

private def countTrue : List Bool → Nat
  | [] => 0
  | true :: rest => countTrue rest + 1
  | false :: rest => countTrue rest

private theorem countTrue_le_length : ∀ l : List Bool, countTrue l ≤ l.length
  | [] => Nat.le_refl 0
  | true :: rest => Nat.succ_le_succ (countTrue_le_length rest)
  | false :: rest => Nat.le_trans (countTrue_le_length rest) (Nat.le_succ _)

private theorem countTrue_eq_length_all_true :
    ∀ (l : List Bool), countTrue l = l.length →
      ∀ pos (hPos : pos < l.length), l[pos]'hPos = true
  | [], _, pos, hPos => by cases hPos
  | true :: rest, hEq, 0, _ => rfl
  | true :: rest, hEq, pos + 1, hPos => by
    have hRest : countTrue rest = rest.length := by
      simp [countTrue] at hEq; omega
    exact countTrue_eq_length_all_true rest hRest pos (Nat.lt_of_succ_lt_succ hPos)
  | false :: rest, hEq, _, _ => by
    have hLe := countTrue_le_length rest
    simp [countTrue] at hEq
    omega

private theorem countTrue_monotone_and_flip :
    ∀ (l1 l2 : List Bool),
      l1.length = l2.length →
      (∀ pos (h1 : pos < l1.length) (h2 : pos < l2.length),
        l1[pos]'h1 = true → l2[pos]'h2 = true) →
      countTrue l1 ≤ countTrue l2 ∧
      ((∃ (pos : Nat) (h1 : pos < l1.length) (h2 : pos < l2.length),
        l1[pos]'h1 = false ∧ l2[pos]'h2 = true) →
        countTrue l1 < countTrue l2)
  | [], [], _, _ => by
    refine ⟨Nat.le_refl 0, ?_⟩
    rintro ⟨_, h1, _⟩; cases h1
  | [], _ :: _, hLen, _ => by simp at hLen
  | _ :: _, [], hLen, _ => by simp at hLen
  | a :: r1, b :: r2, hLen, hMono => by
    have hLenR : r1.length = r2.length := by simpa using hLen
    have hMonoR : ∀ pos (h1 : pos < r1.length) (h2 : pos < r2.length),
        r1[pos]'h1 = true → r2[pos]'h2 = true := by
      intro pos h1 h2 hT
      exact hMono (pos + 1) (Nat.succ_lt_succ h1) (Nat.succ_lt_succ h2) hT
    have ⟨hLeR, hLtR⟩ := countTrue_monotone_and_flip r1 r2 hLenR hMonoR
    cases a <;> cases b
    · refine ⟨by simpa [countTrue] using hLeR, ?_⟩
      rintro ⟨pos, h1, h2, hF, hT⟩
      cases pos with
      | zero => cases hT
      | succ p =>
        simpa [countTrue] using hLtR ⟨p, Nat.lt_of_succ_lt_succ h1, Nat.lt_of_succ_lt_succ h2, hF, hT⟩
    · refine ⟨by simp [countTrue]; omega, ?_⟩
      intro _
      simp [countTrue]; omega
    · have hContra := hMono 0 (Nat.zero_lt_succ _) (Nat.zero_lt_succ _) rfl
      cases hContra
    · refine ⟨by simp [countTrue]; omega, ?_⟩
      rintro ⟨pos, h1, h2, hF, hT⟩
      cases pos with
      | zero => cases hF
      | succ p =>
        have hLt := hLtR ⟨p, Nat.lt_of_succ_lt_succ h1, Nat.lt_of_succ_lt_succ h2, hF, hT⟩
        simp [countTrue]; omega

private theorem reaches_a_cycle_csr_loop0_sound (numNodes : Std.Usize) :
    ∀ (rem : Nat) (accVec outVec : alloc.vec.Vec Bool) (fillIdx : Std.Usize),
      fillIdx.val ≤ numNodes.val →
      numNodes.val - fillIdx.val = rem →
      accVec.val.length = fillIdx.val →
      (∀ pos (hPos : pos < accVec.val.length), accVec.val[pos]'hPos = false) →
      reaches_a_cycle_csr_loop0 numNodes accVec fillIdx = ok outVec →
      outVec.val.length = numNodes.val ∧
      (∀ pos (hPos : pos < outVec.val.length), outVec.val[pos]'hPos = false) := by
  intro rem
  induction rem with
  | zero =>
    intro accVec outVec fillIdx hLe hRem hLen hAllFalse hLoop
    have hEq : fillIdx.val = numNodes.val := by omega
    have hNotLt : ¬ (fillIdx < numNodes) := by rw [usize_lt_iff]; omega
    unfold reaches_a_cycle_csr_loop0 at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold reaches_a_cycle_csr_loop0.body at hBody
    dsimp only at hBody
    simp only [hNotLt, ↓reduceIte] at hBody
    have hREq : (ControlFlow.done accVec :
        ControlFlow (alloc.vec.Vec Bool × Std.Usize) (alloc.vec.Vec Bool)) = r := by
      have hOpt := congrArg Option.ofRustM hBody
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    subst hREq
    have hOutEq := ok_vec_bool_inj hAfter
    subst hOutEq
    exact ⟨by omega, hAllFalse⟩
  | succ prevRem ih =>
    intro accVec outVec fillIdx hLe hRem hLen hAllFalse hLoop
    have hLtVal : fillIdx.val < numNodes.val := by omega
    have hLt : fillIdx < numNodes := (usize_lt_iff fillIdx numNodes).mpr hLtVal
    unfold reaches_a_cycle_csr_loop0 at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold reaches_a_cycle_csr_loop0.body at hBody
    dsimp only at hBody
    simp only [hLt, ↓reduceIte] at hBody
    obtain ⟨pushedVec, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hBody
    have hPushVal : pushedVec.val = accVec.val ++ [false] :=
      (vec_push_succeeds accVec false).ofOk pushedVec hPushEq
    rw [saturating_add_usize_eq, bind_ok] at hAfterPush
    have hREq : (ControlFlow.cont (pushedVec, UScalar.saturating_add fillIdx 1#usize) :
        ControlFlow (alloc.vec.Vec Bool × Std.Usize) (alloc.vec.Vec Bool)) = r := by
      have hOpt := congrArg Option.ofRustM hAfterPush
      simpa [Option.ofRustM, RustM.match.ok] using hOpt
    subst hREq
    dsimp only at hAfter
    have hNextIdxVal : (UScalar.saturating_add fillIdx 1#usize).val = fillIdx.val + 1 := by
      have hBound : fillIdx.val < Usize.max := by
        have := numNodes.hBounds
        have hMax := usize_max_eq_pow
        omega
      exact saturating_add_one_val fillIdx hBound
    have hPushedLen : pushedVec.val.length = (UScalar.saturating_add fillIdx 1#usize).val := by
      rw [hPushVal, List.length_append]; simp [hLen, hNextIdxVal]
    have hPushedFalse : ∀ pos (hPos : pos < pushedVec.val.length), pushedVec.val[pos]'hPos = false := by
      intro pos hPos
      have hPos' : pos < (accVec.val ++ [false]).length := by simpa [hPushVal] using hPos
      have hGet : pushedVec.val[pos]'hPos = (accVec.val ++ [false])[pos]'hPos' := by
        simp [hPushVal]
      rw [hGet]
      by_cases hLtA : pos < accVec.val.length
      · rw [List.getElem_append_left hLtA]; exact hAllFalse pos hLtA
      · have hEqA : pos - accVec.val.length = 0 := by simp at hPos'; omega
        rw [List.getElem_append_right (Nat.le_of_not_lt hLtA)]
        simp [hEqA]
    exact ih pushedVec outVec (UScalar.saturating_add fillIdx 1#usize)
      (by omega) (by omega) hPushedLen hPushedFalse hAfter

private def IsPeelFixpoint
    (adjOffsets adjTargets : List Std.Usize) (peeled : List Bool) : Prop :=
  ∀ pos (hPos : pos < peeled.length),
    peeled[pos]'hPos = false →
    ¬ AllSuccsPeeledSpec peeled adjTargets
        (sliceGetUsizeOrPure adjOffsets pos adjTargets.length)
        (sliceGetUsizeOrPure adjOffsets (pos + 1) adjTargets.length)

private theorem reaches_a_cycle_csr_loop1_sound
    (numNodes : Nat) (adjOffsets adjTargets : Slice Std.Usize) :
    ∀ (remNat : Nat) (remaining : Std.Usize) (changed : Bool)
      (curVec outVec : alloc.vec.Vec Bool),
      remaining.val = remNat →
      curVec.val.length = numNodes →
      (∀ node (hIn : node < curVec.val.length),
        curVec.val[node]'hIn = true →
        InductivelyAcyclic numNodes adjOffsets.val adjTargets.val node) →
      (changed = false → IsPeelFixpoint adjOffsets.val adjTargets.val curVec.val) →
      (changed = true → numNodes ≤ countTrue curVec.val + remaining.val) →
      reaches_a_cycle_csr_loop1 adjOffsets adjTargets curVec remaining changed = ok outVec →
      outVec.val.length = numNodes ∧
      (∀ node (hIn : node < outVec.val.length),
        outVec.val[node]'hIn = true →
        InductivelyAcyclic numNodes adjOffsets.val adjTargets.val node) ∧
      IsPeelFixpoint adjOffsets.val adjTargets.val outVec.val := by
  intro remNat
  induction remNat with
  | zero =>
    intro remaining changed curVec outVec hRem hLen hAcyc hFix hCount hLoop
    have hNotGt : ¬ (remaining > 0#usize) := by
      change ¬ (0#usize < remaining)
      rw [usize_lt_iff]; simp [hRem]
    unfold reaches_a_cycle_csr_loop1 at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold reaches_a_cycle_csr_loop1.body at hBody
    dsimp only at hBody
    simp [hNotGt] at hBody
    subst hBody
    have hOutEq := ok_vec_bool_inj hAfter
    subst hOutEq
    refine ⟨hLen, hAcyc, ?_⟩
    cases changed with
    | false => exact hFix rfl
    | true =>
      have hCntGe : numNodes ≤ countTrue curVec.val := by
        have := hCount rfl; omega
      have hCntLe : countTrue curVec.val ≤ curVec.val.length := countTrue_le_length curVec.val
      have hCntEq : countTrue curVec.val = curVec.val.length := by omega
      intro pos hPos hFalse
      have hTrue := countTrue_eq_length_all_true curVec.val hCntEq pos hPos
      rw [hTrue] at hFalse
      cases hFalse
  | succ prevRem ih =>
    intro remaining changed curVec outVec hRem hLen hAcyc hFix hCount hLoop
    unfold reaches_a_cycle_csr_loop1 at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold reaches_a_cycle_csr_loop1.body at hBody
    dsimp only at hBody
    cases changed with
    | false =>
      simp at hBody
      subst hBody
      have hOutEq := ok_vec_bool_inj hAfter
      subst hOutEq
      exact ⟨hLen, hAcyc, hFix rfl⟩
    | true =>
      have hGt : remaining > 0#usize := by
        change 0#usize < remaining
        rw [usize_lt_iff]; simp [hRem]
      have hNeZero : remaining ≠ 0#usize := by
        intro hZ; subst hZ; simp at hRem
      simp [hGt] at hBody
      rw [vec_deref_eq, bind_ok] at hBody
      obtain ⟨⟨nextVec, stepChanged⟩, hStepEq, hAfterStep⟩ := rustm_bind_eq_ok hBody
      obtain ⟨nextRem, hSubEq, hNextRemVal⟩ := saturating_sub_one_val remaining hNeZero
      simp only [hSubEq, bind_ok] at hAfterStep
      have hREq : (ControlFlow.cont (nextVec, nextRem, stepChanged) :
          ControlFlow (alloc.vec.Vec Bool × Std.Usize × Bool) (alloc.vec.Vec Bool)) = r := by
        have hOpt := congrArg Option.ofRustM hAfterStep
        simpa [Option.ofRustM, RustM.match.ok] using hOpt
      subst hREq
      dsimp only at hAfter
      have ⟨hNextLen, hNextPoint, hNextCh⟩ :=
        peel_cycle_step_sound (vecAsSlice curVec) adjOffsets adjTargets nextVec stepChanged hStepEq
      have hNextLen' : nextVec.val.length = numNodes := by
        simpa [vecAsSlice_val, hLen] using hNextLen
      have hNextMono : ∀ pos (h1 : pos < curVec.val.length) (h2 : pos < nextVec.val.length),
          curVec.val[pos]'h1 = true → nextVec.val[pos]'h2 = true := by
        intro pos h1 h2 hT
        exact (hNextPoint pos (by simpa [vecAsSlice_val] using h1) h2).mpr
          (Or.inl (by simpa [vecAsSlice_val] using hT))
      have hNextAcyc : ∀ node (hIn : node < nextVec.val.length),
          nextVec.val[node]'hIn = true →
          InductivelyAcyclic numNodes adjOffsets.val adjTargets.val node := by
        intro node hIn hTrue
        have hInCur : node < curVec.val.length := by omega
        rcases (hNextPoint node (by simpa [vecAsSlice_val] using hInCur) hIn).mp hTrue with
          hOldTrue | hAllSuccs
        · exact hAcyc node hInCur (by simpa [vecAsSlice_val] using hOldTrue)
        · refine InductivelyAcyclic.intro node ?_
          intro dst ⟨hDstLt, eIdx, hEIn, hGeE, hLtE, hTargetEq⟩
          have hDstInCur : (adjTargets.val[eIdx]'hEIn).val < (vecAsSlice curVec).val.length := by
            simpa [vecAsSlice_val, hLen, hTargetEq] using hDstLt
          have hPeeledDst := hAllSuccs eIdx hGeE hLtE hEIn hDstInCur
          have hDstInCur' : dst < curVec.val.length := by omega
          exact hAcyc dst hDstInCur' (by simpa [vecAsSlice_val, hTargetEq] using hPeeledDst)
      have hNextFix : stepChanged = false → IsPeelFixpoint adjOffsets.val adjTargets.val nextVec.val := by
        intro hNoCh
        have hNoFlip : ∀ pos (h1 : pos < curVec.val.length) (h2 : pos < nextVec.val.length),
            nextVec.val[pos]'h2 = curVec.val[pos]'h1 := by
          intro pos h1 h2
          cases hCur : curVec.val[pos]'h1 with
          | true => exact hNextMono pos h1 h2 hCur
          | false =>
            cases hN : nextVec.val[pos]'h2 with
            | false => rfl
            | true =>
              have hT : stepChanged = true :=
                hNextCh.mpr ⟨pos, by simpa [vecAsSlice_val] using h1, h2,
                  by simpa [vecAsSlice_val] using hCur, hN⟩
              rw [hNoCh] at hT; cases hT
        intro pos hPosN hFalseN hAllN
        have hPosC : pos < curVec.val.length := by omega
        have hFalseC : curVec.val[pos]'hPosC = false := by
          rw [← hNoFlip pos hPosC hPosN]; exact hFalseN
        have hAllC : AllSuccsPeeledSpec (vecAsSlice curVec).val adjTargets.val
            (sliceGetUsizeOrPure adjOffsets.val pos adjTargets.val.length)
            (sliceGetUsizeOrPure adjOffsets.val (pos + 1) adjTargets.val.length) := by
          intro eIdx hGeE hLtE hEIn hDstInC
          have hDstInN : (adjTargets.val[eIdx]'hEIn).val < nextVec.val.length := by
            simpa [vecAsSlice_val, hLen, hNextLen'] using hDstInC
          have hT := hAllN eIdx hGeE hLtE hEIn hDstInN
          have hDstInC' : (adjTargets.val[eIdx]'hEIn).val < curVec.val.length := by
            simpa [vecAsSlice_val] using hDstInC
          have hEq := hNoFlip (adjTargets.val[eIdx]'hEIn).val hDstInC' hDstInN
          rw [hEq] at hT
          exact hT
        have hTrueN := (hNextPoint pos (by simpa [vecAsSlice_val] using hPosC) hPosN).mpr (Or.inr hAllC)
        rw [hFalseN] at hTrueN; cases hTrueN
      have hNextCount : stepChanged = true → numNodes ≤ countTrue nextVec.val + nextRem.val := by
        intro hChTrue
        obtain ⟨pos, hPosC, hPosN, hF, hT⟩ := hNextCh.mp hChTrue
        have ⟨_, hLtCnt⟩ := countTrue_monotone_and_flip curVec.val nextVec.val (by omega) hNextMono
        have hPosC' : pos < curVec.val.length := by simpa [vecAsSlice_val] using hPosC
        have hF' : curVec.val[pos]'hPosC' = false := by simpa [vecAsSlice_val] using hF
        have hStrict := hLtCnt ⟨pos, hPosC', hPosN, hF', hT⟩
        have hPrev := hCount rfl
        omega
      exact ih nextRem stepChanged nextVec outVec (by omega) hNextLen' hNextAcyc hNextFix hNextCount hAfter

private theorem reaches_a_cycle_csr_loop2_sound
    (peeled : alloc.vec.Vec Bool) :
    ∀ (rem : Nat) (outIdx : Std.Usize) (accVec outVec : alloc.vec.Vec Bool),
      outIdx.val ≤ peeled.val.length →
      peeled.val.length - outIdx.val = rem →
      accVec.val.length = outIdx.val →
      (∀ pos (hPosA : pos < accVec.val.length) (hPosP : pos < peeled.val.length),
        accVec.val[pos]'hPosA = !(peeled.val[pos]'hPosP)) →
      reaches_a_cycle_csr_loop2 peeled accVec outIdx = ok outVec →
      outVec.val.length = peeled.val.length ∧
      (∀ pos (hPosO : pos < outVec.val.length) (hPosP : pos < peeled.val.length),
        outVec.val[pos]'hPosO = !(peeled.val[pos]'hPosP)) := by
  intro rem
  induction rem with
  | zero =>
    intro outIdx accVec outVec hLe hRem hLen hInv hLoop
    have hEq : outIdx.val = peeled.val.length := by omega
    unfold reaches_a_cycle_csr_loop2 at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold reaches_a_cycle_csr_loop2.body at hBody
    dsimp only at hBody
    rw [vec_deref_eq, bind_ok] at hBody
    rcases slice_get_cases (vecAsSlice peeled) outIdx with ⟨hIn, _⟩ | ⟨_, hNone⟩
    · simp [vecAsSlice_val] at hIn; omega
    · rw [hNone, bind_ok] at hBody
      have hREq : (ControlFlow.done accVec :
          ControlFlow (alloc.vec.Vec Bool × Std.Usize) (alloc.vec.Vec Bool)) = r := by
        have hOpt := congrArg Option.ofRustM hBody
        simpa [Option.ofRustM, RustM.match.ok] using hOpt
      subst hREq
      have hOutEq := ok_vec_bool_inj hAfter
      subst hOutEq
      exact ⟨by omega, hInv⟩
  | succ prevRem ih =>
    intro outIdx accVec outVec hLe hRem hLen hInv hLoop
    have hIn : outIdx.val < peeled.val.length := by omega
    unfold reaches_a_cycle_csr_loop2 at hLoop
    rw [loop] at hLoop
    obtain ⟨r, hBody, hAfter⟩ := rustm_bind_eq_ok hLoop
    unfold reaches_a_cycle_csr_loop2.body at hBody
    dsimp only at hBody
    rw [vec_deref_eq, bind_ok] at hBody
    rcases slice_get_cases (vecAsSlice peeled) outIdx with ⟨hIn', hSome⟩ | ⟨hGe, _⟩
    · rw [hSome, bind_ok] at hBody
      obtain ⟨pushedVec, hPushEq, hAfterPush⟩ := rustm_bind_eq_ok hBody
      have hPushVal : pushedVec.val = accVec.val ++ [decide (¬ ((vecAsSlice peeled).val[outIdx.val]'hIn' = true))] :=
        (vec_push_succeeds accVec _).ofOk pushedVec hPushEq
      rw [saturating_add_usize_eq, bind_ok] at hAfterPush
      have hREq : (ControlFlow.cont (pushedVec, UScalar.saturating_add outIdx 1#usize) :
          ControlFlow (alloc.vec.Vec Bool × Std.Usize) (alloc.vec.Vec Bool)) = r := by
        have hOpt := congrArg Option.ofRustM hAfterPush
        simpa [Option.ofRustM, RustM.match.ok] using hOpt
      subst hREq
      dsimp only at hAfter
      have hNextIdxVal : (UScalar.saturating_add outIdx 1#usize).val = outIdx.val + 1 := by
        have hBound : outIdx.val < Usize.max := by
          have := peeled.property
          omega
        exact saturating_add_one_val outIdx hBound
      have hPushedLen : pushedVec.val.length = (UScalar.saturating_add outIdx 1#usize).val := by
        rw [hPushVal, List.length_append]; simp [hLen, hNextIdxVal]
      have hPushedInv : ∀ pos (hPosU : pos < pushedVec.val.length) (hPosP : pos < peeled.val.length),
          pushedVec.val[pos]'hPosU = !(peeled.val[pos]'hPosP) := by
        intro pos hPosU hPosP
        have hPos' : pos < (accVec.val ++ [decide (¬ ((vecAsSlice peeled).val[outIdx.val]'hIn' = true))]).length := by
          simpa [hPushVal] using hPosU
        have hGet : pushedVec.val[pos]'hPosU =
            (accVec.val ++ [decide (¬ ((vecAsSlice peeled).val[outIdx.val]'hIn' = true))])[pos]'hPos' := by
          simp [hPushVal]
        rw [hGet]
        by_cases hLtA : pos < accVec.val.length
        · rw [List.getElem_append_left hLtA]; exact hInv pos hLtA hPosP
        · have hEqIdx : pos = outIdx.val := by simp at hPos'; omega
          subst hEqIdx
          have hSub0 : outIdx.val - accVec.val.length = 0 := by omega
          rw [List.getElem_append_right (Nat.le_of_not_lt hLtA)]
          simp [hSub0, vecAsSlice_val]
      exact ih (UScalar.saturating_add outIdx 1#usize) pushedVec outVec
        (by omega) (by omega) hPushedLen hPushedInv hAfter
    · simp [vecAsSlice_val] at hGe; omega

private theorem inductively_acyclic_along_reachable
    {numNodes : Nat} {adjOffsets adjTargets : List Std.Usize} {src dst : Nat}
    (hAcyc : InductivelyAcyclic numNodes adjOffsets adjTargets src)
    (hReach : InBoundsReachable numNodes adjOffsets adjTargets src dst) :
    InductivelyAcyclic numNodes adjOffsets adjTargets dst := by
  induction hReach with
  | refl _ => exact hAcyc
  | step hEdge _ ih =>
    cases hAcyc with
    | intro _ hSuccs => exact ih (hSuccs _ hEdge)

private theorem nonEmptyPath_to_reachable
    {numNodes : Nat} {adjOffsets adjTargets : List Std.Usize} {src dst : Nat}
    (hPath : InBoundsNonEmptyPath numNodes adjOffsets adjTargets src dst) :
    InBoundsReachable numNodes adjOffsets adjTargets src dst := by
  induction hPath with
  | single hEdge => exact InBoundsReachable.step hEdge (InBoundsReachable.refl _)
  | cons hEdge _ ih => exact InBoundsReachable.step hEdge ih

private theorem inductively_acyclic_no_self_loop
    {numNodes : Nat} {adjOffsets adjTargets : List Std.Usize} {w : Nat}
    (hAcyc : InductivelyAcyclic numNodes adjOffsets adjTargets w) :
    ¬ InBoundsNonEmptyPath numNodes adjOffsets adjTargets w w := by
  induction hAcyc with
  | intro node hSuccs ih =>
    intro hPath
    cases hPath with
    | single hEdge =>
      exact ih node hEdge (InBoundsNonEmptyPath.single hEdge)
    | cons hEdge hRest =>
      have hMidAcyc := hSuccs _ hEdge
      have hBackReach := nonEmptyPath_to_reachable hRest
      -- Concatenate `hRest` (mid ->+ node) with `hEdge` (node -> mid) to get `mid ->+ mid`.
      have hConcat : ∀ {a b c : Nat},
          InBoundsNonEmptyPath numNodes adjOffsets adjTargets a b →
          HasInBoundsCsrEdge numNodes adjOffsets adjTargets b c →
          InBoundsNonEmptyPath numNodes adjOffsets adjTargets a c := by
        intro a b c hP hE
        induction hP with
        | single h1 => exact InBoundsNonEmptyPath.cons h1 (InBoundsNonEmptyPath.single hE)
        | cons h1 _ ihP => exact InBoundsNonEmptyPath.cons h1 (ihP hE)
      exact ih _ hEdge (hConcat hRest hEdge)

private theorem inductively_acyclic_no_cycle
    {numNodes : Nat} {adjOffsets adjTargets : List Std.Usize} {node : Nat}
    (hAcyc : InductivelyAcyclic numNodes adjOffsets adjTargets node) :
    ¬ CanReachCycle numNodes adjOffsets adjTargets node := by
  rintro ⟨w, _, hReach, hCycle⟩
  exact inductively_acyclic_no_self_loop (inductively_acyclic_along_reachable hAcyc hReach) hCycle

private theorem pigeonhole_nat :
    ∀ (n : Nat) (f : Nat → Nat),
      (∀ k, k ≤ n → f k < n) →
      ∃ i j, i < j ∧ j ≤ n ∧ f i = f j := by
  intro n
  induction n with
  | zero =>
    intro f hLt
    have := hLt 0 (Nat.le_refl 0)
    omega
  | succ m ih =>
    intro f hLt
    by_cases hHit : ∃ k, k ≤ m + 1 ∧ f k = m
    · rcases hHit with ⟨k0, hK0Le, hFK0⟩
      by_cases hSecond : ∃ k, k ≤ m + 1 ∧ k ≠ k0 ∧ f k = m
      · rcases hSecond with ⟨k1, hK1Le, hNe, hFK1⟩
        by_cases hOrd : k0 < k1
        · exact ⟨k0, k1, hOrd, hK1Le, by rw [hFK0, hFK1]⟩
        · exact ⟨k1, k0, by omega, hK0Le, by rw [hFK0, hFK1]⟩
      · let g : Nat → Nat := fun x => if x < k0 then f x else f (x + 1)
        have hGLt : ∀ x, x ≤ m → g x < m := by
          intro x hXLe
          by_cases hXLt : x < k0
          · have hFxLt : f x < m + 1 := hLt x (by omega)
            have hNeM : f x ≠ m := by
              intro hEqM
              exact hSecond ⟨x, by omega, by omega, hEqM⟩
            simpa [g, hXLt] using (show f x < m by omega)
          · have hFxLt : f (x + 1) < m + 1 := hLt (x + 1) (by omega)
            have hNeM : f (x + 1) ≠ m := by
              intro hEqM
              exact hSecond ⟨x + 1, by omega, by omega, hEqM⟩
            simpa [g, hXLt] using (show f (x + 1) < m by omega)
        obtain ⟨i, j, hIJ, hJLe, hGEq⟩ := ih g hGLt
        by_cases hILt : i < k0
        · by_cases hJLt : j < k0
          · exact ⟨i, j, hIJ, by omega, by simpa [g, hILt, hJLt] using hGEq⟩
          · exact ⟨i, j + 1, by omega, by omega, by simpa [g, hILt, hJLt] using hGEq⟩
        · have hNotJLt : ¬ (j < k0) := by omega
          exact ⟨i + 1, j + 1, by omega, by omega, by simpa [g, hILt, hNotJLt] using hGEq⟩
    · have hLtM : ∀ k, k ≤ m → f k < m := by
        intro k hKLe
        have hFk := hLt k (by omega)
        have hNeM : f k ≠ m := fun hEq => hHit ⟨k, by omega, hEq⟩
        omega
      obtain ⟨i, j, hIJ, hJLe, hEq⟩ := ih f hLtM
      exact ⟨i, j, hIJ, by omega, hEq⟩

private theorem fixpoint_unpeeled_has_unpeeled_succ
    {adjOffsets adjTargets : List Std.Usize} {peeled : List Bool}
    (hFix : IsPeelFixpoint adjOffsets adjTargets peeled)
    {u : Nat} (hU : u < peeled.length) (hFalse : peeled[u]'hU = false) :
    ∃ (dst : Nat) (hDst : dst < peeled.length),
      HasInBoundsCsrEdge peeled.length adjOffsets adjTargets u dst ∧
      peeled[dst]'hDst = false := by
  have hNotAll := hFix u hU hFalse
  unfold AllSuccsPeeledSpec at hNotAll
  have hEx : ∃ edgeIdx,
      sliceGetUsizeOrPure adjOffsets u adjTargets.length ≤ edgeIdx ∧
      edgeIdx < sliceGetUsizeOrPure adjOffsets (u + 1) adjTargets.length ∧
      ∃ (hEIn : edgeIdx < adjTargets.length)
        (hDstIn : (adjTargets[edgeIdx]'hEIn).val < peeled.length),
        peeled[(adjTargets[edgeIdx]'hEIn).val]'hDstIn = false := by
    by_contra hNone
    apply hNotAll
    intro edgeIdx hGe hLt hEIn hDstIn
    cases hVal : peeled[(adjTargets[edgeIdx]'hEIn).val]'hDstIn with
    | true => rfl
    | false =>
      exact False.elim (hNone ⟨edgeIdx, hGe, hLt, hEIn, hDstIn, hVal⟩)
  rcases hEx with ⟨edgeIdx, hGe, hLt, hEIn, hDstIn, hDstFalse⟩
  exact ⟨(adjTargets[edgeIdx]'hEIn).val, hDstIn,
    ⟨hDstIn, edgeIdx, hEIn, hGe, hLt, rfl⟩, hDstFalse⟩

private theorem fixpoint_unpeeled_reaches_cycle
    {adjOffsets adjTargets : List Std.Usize} {peeled : List Bool}
    (hFix : IsPeelFixpoint adjOffsets adjTargets peeled)
    {start : Nat} (hStart : start < peeled.length) (hStartFalse : peeled[start]'hStart = false) :
    CanReachCycle peeled.length adjOffsets adjTargets start := by
  let Unpeeled := { x : Nat // ∃ (hX : x < peeled.length), peeled[x]'hX = false }
  have hStepFn : ∀ x : Unpeeled,
      ∃ y : Unpeeled, HasInBoundsCsrEdge peeled.length adjOffsets adjTargets x.1 y.1 := by
    rintro ⟨u, hU, hUFalse⟩
    obtain ⟨dst, hDst, hEdge, hDstFalse⟩ := fixpoint_unpeeled_has_unpeeled_succ hFix hU hUFalse
    exact ⟨⟨dst, hDst, hDstFalse⟩, hEdge⟩
  let stepNode : Unpeeled → Unpeeled := fun x => Classical.choose (hStepFn x)
  have hStepEdge : ∀ x : Unpeeled,
      HasInBoundsCsrEdge peeled.length adjOffsets adjTargets x.1 (stepNode x).1 :=
    fun x => Classical.choose_spec (hStepFn x)
  let walk : Nat → Unpeeled :=
    Nat.rec ⟨start, hStart, hStartFalse⟩ (fun _ cur => stepNode cur)
  have hWalkEdge : ∀ k : Nat,
      HasInBoundsCsrEdge peeled.length adjOffsets adjTargets (walk k).1 (walk (k + 1)).1 :=
    fun k => hStepEdge (walk k)
  have hWalkLt : ∀ k : Nat, k ≤ peeled.length → (walk k).1 < peeled.length :=
    fun k _ => (walk k).2.1
  obtain ⟨i, j, hIJ, _, hEq⟩ := pigeonhole_nat peeled.length (fun k => (walk k).1) hWalkLt
  have hReachPrefix : ∀ k : Nat,
      InBoundsReachable peeled.length adjOffsets adjTargets start (walk k).1 := by
    intro k
    have hGen : ∀ (d a : Nat),
        InBoundsReachable peeled.length adjOffsets adjTargets (walk a).1 (walk (a + d)).1 := by
      intro d
      induction d with
      | zero => intro a; exact InBoundsReachable.refl _
      | succ d' ihD =>
        intro a
        have h1 := hWalkEdge a
        have h2 := ihD (a + 1)
        have hIdx : a + 1 + d' = a + (d' + 1) := by omega
        rw [hIdx] at h2
        exact InBoundsReachable.step h1 h2
    simpa [walk] using hGen k 0
  have hNonEmptyDiff : ∀ (d a : Nat),
      InBoundsNonEmptyPath peeled.length adjOffsets adjTargets (walk a).1 (walk (a + d + 1)).1 := by
    intro d
    induction d with
    | zero => intro a; exact InBoundsNonEmptyPath.single (hWalkEdge a)
    | succ d' ihD =>
      intro a
      have h1 := hWalkEdge a
      have h2 := ihD (a + 1)
      have hIdx : a + 1 + d' + 1 = a + (d' + 1) + 1 := by omega
      rw [hIdx] at h2
      exact InBoundsNonEmptyPath.cons h1 h2
  have hCyclePath : InBoundsNonEmptyPath peeled.length adjOffsets adjTargets (walk i).1 (walk i).1 := by
    have hDiff := hNonEmptyDiff (j - i - 1) i
    have hSum : i + (j - i - 1) + 1 = j := by omega
    rw [hSum, ← hEq] at hDiff
    exact hDiff
  exact ⟨(walk i).1, (walk i).2.1, hReachPrefix i, hCyclePath⟩

/-- **Headline CSR Cycle-Detection Soundness & Completeness Theorem**:
    Whenever Hax-extracted `graph.reaches_a_cycle_csr` produces `result`:
    1. `result.val.length = numNodes.val`, and
    2. For every node `u < numNodes`, `result[u] = true` **if and only if** `u`
       can reach a directed cycle in the CSR graph (`CanReachCycle`). -/
theorem reaches_a_cycle_csr_iff
    (numNodes : Std.Usize) (adjOffsets adjTargets : Slice Std.Usize)
    (result : alloc.vec.Vec Bool)
    (hRes : reaches_a_cycle_csr numNodes adjOffsets adjTargets = ok result) :
    result.val.length = numNodes.val ∧
    (∀ node (hIn : node < result.val.length),
      result.val[node]'hIn = true ↔
        CanReachCycle numNodes.val adjOffsets.val adjTargets.val node) := by
  unfold reaches_a_cycle_csr at hRes
  rw [vec_with_capacity_eq, bind_ok] at hRes
  obtain ⟨peeled1, hLoop0, hAfter0⟩ := rustm_bind_eq_ok hRes
  have ⟨hLen1, hAllFalse1⟩ :=
    reaches_a_cycle_csr_loop0_sound numNodes numNodes.val (emptyVec Bool) peeled1 0#usize
      (Nat.zero_le _) (by simp) (by simp [emptyVec_val])
      (fun pos hPos => by simp [emptyVec_val] at hPos) hLoop0
  obtain ⟨peeled2, hLoop1, hAfter1⟩ := rustm_bind_eq_ok hAfter0
  have ⟨hLen2, hAcyc2, hFix2⟩ :=
    reaches_a_cycle_csr_loop1_sound numNodes.val adjOffsets adjTargets numNodes.val numNodes true
      peeled1 peeled2 rfl hLen1
      (fun node hIn hT => by have := hAllFalse1 node hIn; rw [this] at hT; cases hT)
      (fun h => by cases h)
      (fun _ => Nat.le_add_left _ _)
      hLoop1
  obtain ⟨lenVal, _, hAfterLen⟩ := rustm_bind_eq_ok hAfter1
  rw [vec_with_capacity_eq, bind_ok] at hAfterLen
  have ⟨hOutLen, hOutInv⟩ :=
    reaches_a_cycle_csr_loop2_sound peeled2 peeled2.val.length 0#usize (emptyVec Bool) result
      (Nat.zero_le _) (by simp) (by simp [emptyVec_val])
      (fun pos hPosA _ => by simp [emptyVec_val] at hPosA) hAfterLen
  refine ⟨by omega, ?_⟩
  intro node hIn
  have hIn2 : node < peeled2.val.length := by omega
  have hNeg := hOutInv node hIn hIn2
  cases hP : peeled2.val[node]'hIn2 with
  | true =>
    rw [hP] at hNeg
    simp only [Bool.not_true] at hNeg
    constructor
    · intro hT; rw [hNeg] at hT; cases hT
    · intro hCyc
      exact False.elim (inductively_acyclic_no_cycle (hAcyc2 node hIn2 hP) hCyc)
  | false =>
    rw [hP] at hNeg
    simp only [Bool.not_false] at hNeg
    constructor
    · intro _
      have hCyc := fixpoint_unpeeled_reaches_cycle hFix2 hIn2 hP
      simpa [hLen2] using hCyc
    · intro _; exact hNeg

end BuriKernel.Verification.Graph
