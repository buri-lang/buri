import BuriKernel.Verification.InlineSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Inlining Shift & RC Lattice Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.inline.*`), which is called directly by
`layered.rs` (`Shift::of`) and `rc.rs` (`join`):

1. `shift_local_id_sound`: whenever `inline.shift_local_id base localId`
   succeeds with `Some shifted`, `shifted.val = base.val + localId.val`, so
   every shifted callee local lies at or above `base` (strictly disjoint from
   all caller locals `0..base`).
2. `shift_local_id_injective`: distinct callee locals never map to the same
   shifted local id.
3. `join_counted_pair_lattice_laws`: `inline.join_counted_pair` is commutative,
   associative, idempotent, has bottom `No`, and absorbing top `Yes`.
4. `join_counted_sound`: Hax-extracted `inline.join_counted` agrees exactly
   with `joinCountedListSpec` (including its early-exit on `Yes`).
5. `join_counted_monotone`: increasing any component in `No ≤ Unknown ≤ Yes`
   never decreases `inline.join_counted`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.inline
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Inline

private theorem ok_opt_usize_inj {leftOpt rightOpt : core.option.Option Std.Usize}
    (hEq : (ok leftOpt : RustM (core.option.Option Std.Usize)) = ok rightOpt) :
    leftOpt = rightOpt := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_answer_inj {leftAns rightAns : CountedAnswer}
    (hEq : (ok leftAns : RustM CountedAnswer) = ok rightAns) :
    leftAns = rightAns := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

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

/-- **Capture-Avoiding Local Shift Theorem**: Whenever Hax-extracted
    `inline.shift_local_id base localId` succeeds with `Some shifted`,
    `shifted.val = base.val + localId.val`, guaranteeing strict disjointness
    from all caller locals `< base.val`. -/
theorem shift_local_id_sound
    (base localId shifted : Std.Usize)
    (hShift : shift_local_id base localId = ok (some shifted)) :
    shifted.val = base.val + localId.val ∧ base.val ≤ shifted.val := by
  unfold shift_local_id core.num.Usize.checked_add core.num.Usize.overflowing_add at hShift
  unfold rust_primitives.arithmetic.overflowing_add_usize at hShift
  rw [bind_ok] at hShift
  have hSpec := UScalar.overflowing_add_eq base localId
  dsimp only at hSpec
  set res := UScalar.overflowing_add base localId
  by_cases hOv : base.val + localId.val > UScalar.max .Usize
  · simp only [hOv, ↓reduceIte] at hSpec
    rcases hSpec with ⟨_, hSnd⟩
    have hRes : (if res.2 = true then ok none else ok (some res.1)) = ok (some shifted) := hShift
    rw [hSnd] at hRes
    simp only [↓reduceIte] at hRes
    cases ok_opt_usize_inj hRes
  · simp only [hOv, ↓reduceIte] at hSpec
    rcases hSpec with ⟨hFst, hSnd⟩
    have hRes : (if res.2 = true then ok none else ok (some res.1)) = ok (some shifted) := hShift
    rw [hSnd] at hRes
    simp only [Bool.false_eq_true, ↓reduceIte] at hRes
    have hEq : res.1 = shifted := Option.some.inj (ok_opt_usize_inj hRes)
    subst hEq
    omega

/-- **Local Shift Injectivity Theorem**: Shifting two callee locals by the same
    caller `base` maps them to the same id only if they were already identical. -/
theorem shift_local_id_injective
    (base localA localB shifted : Std.Usize)
    (hA : shift_local_id base localA = ok (some shifted))
    (hB : shift_local_id base localB = ok (some shifted)) :
    localA = localB := by
  have ⟨hValA, _⟩ := shift_local_id_sound base localA shifted hA
  have ⟨hValB, _⟩ := shift_local_id_sound base localB shifted hB
  exact UScalar.eq_of_val_eq (by omega)

/-- **RC Lattice Pair Laws**: Hax-extracted `inline.join_counted_pair` is a
    bounded join-semilattice with bottom `No` and absorbing top `Yes`. -/
theorem join_counted_pair_lattice_laws :
    (∀ lhs rhs : CountedAnswer, join_counted_pair lhs rhs = join_counted_pair rhs lhs) ∧
    (∀ answer : CountedAnswer, join_counted_pair answer answer = ok answer) ∧
    (∀ answer : CountedAnswer, join_counted_pair .No answer = ok answer) ∧
    (∀ answer : CountedAnswer, join_counted_pair .Yes answer = ok .Yes) ∧
    (∀ a b c ab bc : CountedAnswer,
      join_counted_pair a b = ok ab →
      join_counted_pair b c = ok bc →
      join_counted_pair ab c = join_counted_pair a bc) := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro lhs rhs; cases lhs <;> cases rhs <;> rfl
  · intro answer; cases answer <;> rfl
  · intro answer; cases answer <;> rfl
  · intro answer; cases answer <;> rfl
  · intro a b c ab bc hAB hBC
    cases a <;> cases b <;> cases c <;>
      have h1 := ok_answer_inj hAB <;>
      have h2 := ok_answer_inj hBC <;>
      subst h1 <;> subst h2 <;> rfl

private def joinPairPure (lhs rhs : CountedAnswer) : CountedAnswer :=
  match lhs, rhs with
  | .Yes, _ | _, .Yes => .Yes
  | .Unknown, _ | _, .Unknown => .Unknown
  | .No, .No => .No

private theorem join_counted_pair_eq_pure (lhs rhs : CountedAnswer) :
    join_counted_pair lhs rhs = ok (joinPairPure lhs rhs) := by
  cases lhs <;> cases rhs <;> rfl

private theorem counted_answer_eq_yes (ans : CountedAnswer) :
    CountedAnswer.Insts.CoreCmpPartialEqCountedAnswer.eq ans .Yes =
      ok (match ans with | .Yes => true | _ => false) := by
  cases ans <;>
    simp [CountedAnswer.Insts.CoreCmpPartialEqCountedAnswer.eq, CountedAnswer.read_discriminant]

private theorem join_counted_loop_sound
    (parts : Slice CountedAnswer) :
    ∀ (remaining : Nat) (idx : Std.Usize) (acc : CountedAnswer),
      parts.val.length - idx.val = remaining →
      join_counted_loop idx parts acc =
        ok (joinPairPure acc (joinCountedListSpec (parts.val.drop idx.val))) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx acc hRem
    unfold join_counted_loop
    rw [loop]
    unfold join_counted_loop.body
    dsimp only
    rcases slice_get_cases parts idx with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      dsimp only
      rw [bind_ok]
      have hDrop : parts.val.drop idx.val = [] := List.drop_eq_nil_of_le hOut
      rw [hDrop]
      cases acc <;> rfl
  | succ prevRem ih =>
    intro idx acc hRem
    have hIn : idx.val < parts.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := parts.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    have hDropCons : parts.val.drop idx.val =
        (parts.val[idx.val]'hIn) :: parts.val.drop (idx.val + 1) :=
      List.drop_eq_getElem_cons hIn
    unfold join_counted_loop
    rw [loop]
    unfold join_counted_loop.body
    dsimp only
    rcases slice_get_cases parts idx with ⟨hInP, hGetP⟩ | ⟨hOutP, _⟩
    · rw [hGetP, bind_ok]
      dsimp only
      generalize hElemEq : parts.val[idx.val]'hInP = elem
      rw [hElemEq] at hDropCons
      rw [join_counted_pair_eq_pure, bind_ok]
      cases hNextAcc : joinPairPure acc elem with
      | Yes =>
        rw [counted_answer_eq_yes .Yes, bind_ok]
        simp only [↓reduceIte, bind_ok]
        have hEqYes : joinPairPure acc (joinCountedListSpec (parts.val.drop idx.val)) = .Yes := by
          rw [hDropCons]
          cases acc <;> cases elem <;> cases hRest : joinCountedListSpec (parts.val.drop (idx.val + 1)) <;>
            simp [joinPairPure, joinCountedListSpec, hRest] at hNextAcc ⊢
        rw [hEqYes]
      | No =>
        rw [counted_answer_eq_yes .No, bind_ok]
        simp only [Bool.false_eq_true, ↓reduceIte]
        rw [saturating_add_usize_eq, bind_ok, bind_ok]
        change join_counted_loop (UScalar.saturating_add idx 1#usize) parts .No = _
        have hTail := ih (UScalar.saturating_add idx 1#usize) .No (by omega)
        rw [hTail, hNextVal, hDropCons]
        cases acc <;> cases elem <;> cases hRest : joinCountedListSpec (parts.val.drop (idx.val + 1)) <;>
          simp [joinPairPure, joinCountedListSpec, hRest] at hNextAcc ⊢
      | Unknown =>
        rw [counted_answer_eq_yes .Unknown, bind_ok]
        simp only [Bool.false_eq_true, ↓reduceIte]
        rw [saturating_add_usize_eq, bind_ok, bind_ok]
        change join_counted_loop (UScalar.saturating_add idx 1#usize) parts .Unknown = _
        have hTail := ih (UScalar.saturating_add idx 1#usize) .Unknown (by omega)
        rw [hTail, hNextVal, hDropCons]
        cases acc <;> cases elem <;> cases hRest : joinCountedListSpec (parts.val.drop (idx.val + 1)) <;>
          simp [joinPairPure, joinCountedListSpec, hRest] at hNextAcc ⊢
    · omega

/-- **Headline RC Lattice Join Theorem**: Hax-extracted `inline.join_counted`
    equals `joinCountedListSpec` for every slice of `CountedAnswer`s, proving
    its short-circuit exit on `Yes` is exact. -/
theorem join_counted_sound (parts : Slice CountedAnswer) :
    join_counted parts = ok (joinCountedListSpec parts.val) := by
  unfold join_counted
  have hLoop := join_counted_loop_sound parts parts.val.length 0#usize .No (by simp)
  have hDrop0 : parts.val.drop (0#usize).val = parts.val := by simp
  rw [hDrop0] at hLoop
  have hNoLeft : joinPairPure .No (joinCountedListSpec parts.val) = joinCountedListSpec parts.val := by
    cases joinCountedListSpec parts.val <;> rfl
  rw [hNoLeft] at hLoop
  exact hLoop

private theorem join_counted_list_monotone :
    ∀ (leftList rightList : List CountedAnswer)
      (hLen : leftList.length = rightList.length),
      (∀ idx (hIn : idx < leftList.length),
        CountedLe (leftList[idx]'hIn) (rightList[idx]'(by omega))) →
      CountedLe (joinCountedListSpec leftList) (joinCountedListSpec rightList) := by
  intro leftList
  induction leftList with
  | nil =>
    intro rightList hLen _
    cases rightList with
    | nil => exact Nat.le_refl _
    | cons _ _ => simp at hLen
  | cons leftHead leftTail ih =>
    intro rightList hLen hPointwise
    cases rightList with
    | nil => simp at hLen
    | cons rightHead rightTail =>
      have hHeadLe : CountedLe leftHead rightHead := hPointwise 0 (by simp)
      have hTailLe : CountedLe (joinCountedListSpec leftTail) (joinCountedListSpec rightTail) :=
        ih rightTail (by simpa using hLen) (fun idx hIn => hPointwise (idx + 1) (by simpa using hIn))
      cases leftHead <;> cases rightHead <;>
        cases hLT : joinCountedListSpec leftTail <;>
        cases hRT : joinCountedListSpec rightTail <;>
        simp [CountedLe, countedRank, joinCountedListSpec, hLT, hRT] at hHeadLe hTailLe ⊢

/-- **RC Lattice Monotonicity Theorem**: Pointwise upgrading of component
    answers in `No ≤ Unknown ≤ Yes` never decreases `inline.join_counted`. -/
theorem join_counted_monotone
    (leftParts rightParts : Slice CountedAnswer)
    (hLen : leftParts.val.length = rightParts.val.length)
    (hPointwise : ∀ idx (hIn : idx < leftParts.val.length),
      CountedLe (leftParts.val[idx]'hIn) (rightParts.val[idx]'(by omega))) :
    CountedLe (joinCountedListSpec leftParts.val) (joinCountedListSpec rightParts.val) :=
  join_counted_list_monotone leftParts.val rightParts.val hLen hPointwise

end BuriKernel.Verification.Inline
