import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Decision-Tree Grouping Kernel

This file states the plain-English mathematical specification of first-match-wins
pattern matching and what it means for a grouped decision tree
(`buri_kernel.decision`) to preserve exact source-order semantics.
-/

open buri_kernel.decision

namespace BuriKernel.Verification.Decision

instance : DecidableEq DecisionHead := fun leftHead rightHead => by
  cases leftHead <;> cases rightHead
  · rename_i a b
    exact if h : a = b then isTrue (by rw [h]) else isFalse (fun heq => h (by cases heq; rfl))
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · rename_i a1 a2 a3 b1 b2 b3
    exact if h : a1 = b1 ∧ a2 = b2 ∧ a3 = b3 then
      isTrue (by rcases h with ⟨rfl, rfl, rfl⟩; rfl)
    else
      isFalse (fun heq => h (by cases heq; exact ⟨rfl, rfl, rfl⟩))
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · rename_i a b
    exact if h : a = b then isTrue (by rw [h]) else isFalse (fun heq => h (by cases heq; rfl))
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · rename_i a b
    exact if h : a = b then isTrue (by rw [h]) else isFalse (fun heq => h (by cases heq; rfl))
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · rename_i a b
    exact if h : a = b then isTrue (by rw [h]) else isFalse (fun heq => h (by cases heq; rfl))
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isFalse (fun h => by cases h)
  · exact isTrue rfl

/-- Whether a match arm with pattern head `armHead` can match a scrutinee whose
    concrete constructor/literal head is `scrutineeHead`. -/
def headMatchesArm (scrutineeHead armHead : DecisionHead) : Bool :=
  match armHead with
  | DecisionHead.Any => true
  | _ => decide (armHead = scrutineeHead)

/-- Evaluates a sequence of arm indices `rowIndices` in order, returning the
    first index whose head matches `scrutineeHead` and whose guard/sub-pattern
    predicate `armBodyMatches` succeeds. -/
def firstMatchingRow
    (armHeads : List DecisionHead)
    (armBodyMatches : Nat → Bool)
    (scrutineeHead : DecisionHead) : List Nat → Option Nat
  | [] => none
  | rowIndex :: remainingRows =>
      match armHeads[rowIndex]? with
      | some armHead =>
          if headMatchesArm scrutineeHead armHead && armBodyMatches rowIndex then
            some rowIndex
          else
            firstMatchingRow armHeads armBodyMatches scrutineeHead remainingRows
      | none =>
          firstMatchingRow armHeads armBodyMatches scrutineeHead remainingRows

/-- Standard linear (top-to-bottom, first-match-wins) evaluation of a `match`
    expression with arm heads `armHeads` and per-arm body/guard matchers
    `armBodyMatches`. -/
def evalLinearMatch
    (armHeads : List DecisionHead)
    (armBodyMatches : Nat → Bool)
    (scrutineeHead : DecisionHead) : Option Nat :=
  firstMatchingRow armHeads armBodyMatches scrutineeHead (List.range armHeads.length)

/-- Finds the group whose head matches `scrutineeHead` and scans its rows in
    order; if no group has `group.head = scrutineeHead`, falls back to the
    final default arm (when `hasDefault = true`). -/
def evalGroupedMatch
    (armHeads : List DecisionHead)
    (armBodyMatches : Nat → Bool)
    (groups : List DecisionGroup)
    (hasDefault : Bool)
    (scrutineeHead : DecisionHead) : Option Nat :=
  match groups.find? (fun group => decide (group.head = scrutineeHead)) with
  | some matchedGroup =>
      firstMatchingRow armHeads armBodyMatches scrutineeHead
        (matchedGroup.rows.val.map fun rowIdx => rowIdx.val)
  | none =>
      if hasDefault then
        let defaultRow := armHeads.length - 1
        firstMatchingRow armHeads armBodyMatches scrutineeHead [defaultRow]
      else
        none

/-- A runtime guard/sub-pattern matcher `armBodyMatches` respects the static
    totality table `armTotals` when every arm marked `total = true` always
    succeeds once its head matches. -/
def TotalityRespected (armTotals : List Bool) (armBodyMatches : Nat → Bool) : Prop :=
  ∀ (rowIndex : Nat), armTotals[rowIndex]? = some true → armBodyMatches rowIndex = true

/-- Strictly increasing list of natural numbers (preserves original source order
    and guarantees no duplicate arm indices inside a group). -/
def StrictlyIncreasing : List Nat → Prop
  | [] => True
  | [_] => True
  | firstIdx :: secondIdx :: rest =>
      firstIdx < secondIdx ∧ StrictlyIncreasing (secondIdx :: rest)

/-- Structural well-formedness of a single decision group against `(armHeads, armTotals)`. -/
structure ValidGroup
    (armHeads : List DecisionHead)
    (armTotals : List Bool)
    (testedCount : Nat)
    (group : DecisionGroup) : Prop where
  headIsConcrete : group.head ≠ DecisionHead.Any
  rowsNonEmpty : group.rows.val ≠ []
  rowsStrictlyIncreasing : StrictlyIncreasing (group.rows.val.map fun rowIdx => rowIdx.val)
  rowsInBoundsAndMatchingHead :
    ∀ (rowIdx : Aeneas.Std.Usize), rowIdx ∈ group.rows.val →
      rowIdx.val < testedCount ∧ armHeads[rowIdx.val]? = some group.head
  lastRowIsTotal :
    ∃ (lastRow : Aeneas.Std.Usize),
      group.rows.val.getLast? = some lastRow ∧
      armTotals[lastRow.val]? = some true

/-- Structural well-formedness of a full decision-tree grouping plan. -/
structure ValidGroupPlan
    (armHeads : List DecisionHead)
    (armTotals : List Bool)
    (groups : List DecisionGroup)
    (hasDefault : Bool) : Prop where
  sameLength : armHeads.length = armTotals.length
  atLeastTwoArms : 2 ≤ armHeads.length
  noEarlyAny :
    ∀ (rowIndex : Nat), rowIndex < armHeads.length - 1 →
      armHeads[rowIndex]? ≠ some DecisionHead.Any
  lastHeadMatchesDefault :
    (armHeads[armHeads.length - 1]? = some DecisionHead.Any) ↔ hasDefault = true
  atLeastTwoGroups : 2 ≤ groups.length
  distinctGroupHeads :
    (groups.map fun group => group.head).Nodup
  everyGroupValid :
    let testedCount := if hasDefault then armHeads.length - 1 else armHeads.length
    ∀ (group : DecisionGroup), group ∈ groups →
      ValidGroup armHeads armTotals testedCount group
  everyTestedRowCovered :
    let testedCount := if hasDefault then armHeads.length - 1 else armHeads.length
    ∀ (rowIndex : Nat), rowIndex < testedCount →
      ∃ (group : DecisionGroup), group ∈ groups ∧
        ∃ (rowUsize : Aeneas.Std.Usize), rowUsize ∈ group.rows.val ∧ rowUsize.val = rowIndex

end BuriKernel.Verification.Decision
