import BuriKernel.Extraction

/-!
# First-Principles Specification of Buri's Pattern Exhaustiveness Kernel

This file defines what it means for a pattern in `buri_kernel::exhaustiveness`
to match a runtime value, when a matrix of patterns covers a tuple of values,
and what a faithful `TypeModel` guarantees about runtime values.

Everything here is written from first principles directly over the Rust types
extracted by Hax/Aeneas (`BuriKernel.Extraction.Types`). Variable names are
kept descriptive so the definitions can be read without deep Lean familiarity.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.exhaustiveness

namespace BuriKernel.Verification.Exhaustiveness

/-! ## Runtime Values

Every Buri value inspected by a `match` expression has a head `Constructor`
(an enum variant, a boolean, a single-constructor struct/tuple/unit, a
fixed-length array, or a literal) applied to zero or more field values.
-/

inductive RuntimeValue where
  | constructed : Constructor → List RuntimeValue → RuntimeValue

/-- Extracts the head constructor of a runtime value. -/
def RuntimeValue.headConstructor : RuntimeValue → Constructor
  | RuntimeValue.constructed headCtor _ => headCtor

/-- Extracts the field values of a runtime value. -/
def RuntimeValue.fieldValues : RuntimeValue → List RuntimeValue
  | RuntimeValue.constructed _ fields => fields

/-! ## Well-Formed Pattern Arenas

`PatternPool` stores pattern nodes in a flat vector so that pattern handles
(`PatternId`) are copyable integers rather than recursive heap trees.
A pool is well-formed when:

1. Index `0` (`PatternId.WILDCARD`) holds `PatternNode.Wildcard`.
2. Every child `PatternId` stored inside node `nodeIndex` has a strictly
   smaller index (`childId.val < nodeIndex`). Because nodes are appended
   bottom-up in Rust, this topological ordering holds automatically and
   guarantees that every pattern handle denotes a finite pattern tree.
-/

/-- Reads the node at `patternId` from `patternPool`, defaulting to `Wildcard`
    if `patternId` is out of bounds (matching `PatternPool::node` in Rust). -/
def lookupPatternNode (patternPool : PatternPool) (patternId : PatternId) : PatternNode :=
  match patternPool.nodes.val[patternId.val]? with
  | some storedNode => storedNode
  | none => PatternNode.Wildcard

/-- Topological acyclicity invariant for a `PatternPool`. -/
structure WellFormedPool (patternPool : PatternPool) : Prop where
  wildcardAtZero :
    lookupPatternNode patternPool PatternId.WILDCARD = PatternNode.Wildcard
  childrenStrictlySmaller :
    ∀ (nodeIndex : Nat) (storedNode : PatternNode),
      patternPool.nodes.val[nodeIndex]? = some storedNode →
      match storedNode with
      | PatternNode.Wildcard => True
      | PatternNode.Constructor _ subpatterns =>
          ∀ (childId : PatternId), childId ∈ subpatterns.val → childId.val < nodeIndex
      | PatternNode.Or alternatives =>
          ∀ (childId : PatternId), childId ∈ alternatives.val → childId.val < nodeIndex

/-! ## First-Principles Pattern Matching Semantics

A pattern node in `patternPool` matches a `RuntimeValue` when:
- `Wildcard` matches any value.
- `Constructor expectedCtor subpatterns` matches `constructed actualCtor fields`
  when `expectedCtor = actualCtor` and every field `fields[fieldIndex]` matches
  either `subpatterns[fieldIndex]` (when present) or `Wildcard` (when omitted,
  which matches Buri's wildcard-padding for omitted struct/variant fields).
- `Or alternatives` matches `value` when at least one alternative in
  `alternatives` matches `value`.
-/

/-- Look up the `fieldIndex`-th subpattern in `subpatterns`, defaulting to
    `PatternId.WILDCARD` when `subpatterns` is shorter than the constructor arity. -/
def subpatternAtOrWildcard (subpatterns : List PatternId) (fieldIndex : Nat) : PatternId :=
  match subpatterns[fieldIndex]? with
  | some childId => childId
  | none => PatternId.WILDCARD

/-- Inductive pattern-matching relation directly over a `PatternPool`. -/
inductive PatternMatches (patternPool : PatternPool) : PatternId → RuntimeValue → Prop where
  | wildcard
      (patternId : PatternId)
      (runtimeValue : RuntimeValue)
      (isWildcard : lookupPatternNode patternPool patternId = PatternNode.Wildcard) :
      PatternMatches patternPool patternId runtimeValue
  | constructor
      (patternId : PatternId)
      (targetConstructor : Constructor)
      (subpatterns : alloc.vec.Vec PatternId)
      (fieldValues : List RuntimeValue)
      (isConstructor :
        lookupPatternNode patternPool patternId =
          PatternNode.Constructor targetConstructor subpatterns)
      (fieldsMatch :
        ∀ (fieldIndex : Nat) (fieldValue : RuntimeValue),
          fieldValues[fieldIndex]? = some fieldValue →
          PatternMatches patternPool
            (subpatternAtOrWildcard subpatterns.val fieldIndex) fieldValue) :
      PatternMatches patternPool patternId
        (RuntimeValue.constructed targetConstructor fieldValues)
  | orAlternative
      (patternId : PatternId)
      (alternatives : alloc.vec.Vec PatternId)
      (chosenAlternative : PatternId)
      (runtimeValue : RuntimeValue)
      (isOrNode : lookupPatternNode patternPool patternId = PatternNode.Or alternatives)
      (alternativeMember : chosenAlternative ∈ alternatives.val)
      (alternativeMatches : PatternMatches patternPool chosenAlternative runtimeValue) :
      PatternMatches patternPool patternId runtimeValue

/-- A list of patterns matches a list of runtime values position-by-position. -/
def PatternListMatches
    (patternPool : PatternPool)
    (patternList : List PatternId)
    (valueList : List RuntimeValue) : Prop :=
  patternList.length = valueList.length ∧
  ∀ (columnIndex : Nat) (patternId : PatternId) (columnValue : RuntimeValue),
    patternList[columnIndex]? = some patternId →
    valueList[columnIndex]? = some columnValue →
    PatternMatches patternPool patternId columnValue

/-- A `PatternMatrix` covers a tuple of runtime values `valueList` when:
    - for an empty tuple (`[]`), the matrix contains at least one zero-column
      row (`bare_rows > 0`), or
    - for a non-empty tuple (`headValue :: restValues`), some row in
      `patternMatrix.rows` matches `headValue` in its head and `restValues` in
      its tail. -/
def MatrixCovers
    (patternPool : PatternPool)
    (patternMatrix : PatternMatrix)
    (valueList : List RuntimeValue) : Prop :=
  match valueList with
  | [] => 0 < patternMatrix.bare_rows.val
  | headValue :: restValues =>
      ∃ (row : PatternRow),
        row ∈ patternMatrix.rows.val ∧
        PatternMatches patternPool row.head headValue ∧
        PatternListMatches patternPool row.tail.val restValues

/-- A single-column arm list covers a runtime value when at least one arm
    pattern matches that value. -/
def ArmsCover
    (patternPool : PatternPool)
    (armPatterns : List PatternId)
    (scrutineeValue : RuntimeValue) : Prop :=
  ∃ (armPattern : PatternId),
    armPattern ∈ armPatterns ∧
    PatternMatches patternPool armPattern scrutineeValue

/-! ## Faithful Type Model Specification

The Rust kernel is generic over `TypeModel` (so `buri-kernel` has zero
dependency on `buri-semantics` type tables). To prove soundness of `is_useful`
and `is_exhaustive`, we specify the minimal semantic contract a `TypeModel`
instance must satisfy relative to a value-typing predicate `ValueHasType`.
-/

/-- Semantic contract connecting a Rust `TypeModel` implementation to a typing
    relation `ValueHasType : Ty → RuntimeValue → Prop`. -/
structure FaithfulTypeModel
    {Model : Type _} {Ty : Type _}
    (typeModelInst : TypeModel Model Ty)
    (model : Model)
    (limitValue : Std.Usize)
    (ValueHasType : Ty → RuntimeValue → Prop) : Prop where
  /-- Whenever `all_constructors` reports a finite complete list for `scrutineeType`,
      every runtime value of `scrutineeType` has its head constructor in that list. -/
  allConstructorsComplete :
    ∀ (scrutineeType : Ty) (completeList : alloc.vec.Vec Constructor) (runtimeValue : RuntimeValue),
      typeModelInst.all_constructors model scrutineeType limitValue =
        ok (core.option.Option.Some completeList) →
      ValueHasType scrutineeType runtimeValue →
      runtimeValue.headConstructor ∈ completeList.val
  /-- Every well-typed constructed value has the exact field count reported by
      `constructor_arity` and field types reported by `field_types`. -/
  constructorFieldsWellTyped :
    ∀ (scrutineeType : Ty) (headCtor : Constructor) (fieldValues : List RuntimeValue),
      ValueHasType scrutineeType (RuntimeValue.constructed headCtor fieldValues) →
      ∃ (arity : Std.Usize) (fieldTypeVec : alloc.vec.Vec Ty),
        typeModelInst.constructor_arity model headCtor scrutineeType = ok arity ∧
        typeModelInst.field_types model headCtor scrutineeType = ok fieldTypeVec ∧
        arity.val = fieldValues.length ∧
        fieldTypeVec.val.length = fieldValues.length ∧
        ∀ (fieldIndex : Nat) (fieldType : Ty) (fieldValue : RuntimeValue),
          fieldTypeVec.val[fieldIndex]? = some fieldType →
          fieldValues[fieldIndex]? = some fieldValue →
          ValueHasType fieldType fieldValue

/-- Pointwise typing of a list of runtime values against column types. -/
def ValuesHaveTypes
    {Ty : Type _}
    (ValueHasType : Ty → RuntimeValue → Prop)
    (columnTypes : List Ty)
    (valueList : List RuntimeValue) : Prop :=
  columnTypes.length = valueList.length ∧
  ∀ (columnIndex : Nat) (columnType : Ty) (columnValue : RuntimeValue),
    columnTypes[columnIndex]? = some columnType →
    valueList[columnIndex]? = some columnValue →
    ValueHasType columnType columnValue

/-! ## Finite Fast-Path Specification (`plainly_covered_finite`)

For simple finite matches (enums and `Bool` where every arm binds at most names
and has no guard), `plainly_covered_finite` returns `true` only when:
1. Every variant index in `0 ..< variantCount` is covered by either an explicit
   `Some variantIndex` arm or a catch-all `None` arm.
2. Every arm is reachable:
   - No arm appears after a catch-all `None` arm.
   - No variant index appears twice.
   - Every explicit `Some variantIndex` is in bounds (`variantIndex < variantCount`).
   - Any catch-all `None` arm appears strictly before all `variantCount`
     variants have already been listed individually.
-/

/-- Specification of an arm sequence accepted by `plainly_covered_finite`. -/
structure FiniteArmsSound
    (variantCount : Nat)
    (armTags : List (core.option.Option Std.Usize)) : Prop where
  /-- Every variant `0 ..< variantCount` is covered by some arm. -/
  everyVariantCovered :
    ∀ (targetVariant : Nat),
      targetVariant < variantCount →
      (∃ (armIndex : Nat) (tag : Std.Usize),
        armTags[armIndex]? = some (core.option.Option.Some tag) ∧ tag.val = targetVariant) ∨
      (∃ (armIndex : Nat),
        armTags[armIndex]? = some core.option.Option.None)
  /-- No explicit variant tag is out of bounds. -/
  allTagsInBounds :
    ∀ (armIndex : Nat) (tag : Std.Usize),
      armTags[armIndex]? = some (core.option.Option.Some tag) →
      tag.val < variantCount
  /-- No two arms match the same explicit variant tag. -/
  noDuplicateVariantArms :
    ∀ (firstIndex secondIndex : Nat) (firstTag secondTag : Std.Usize),
      firstIndex < secondIndex →
      armTags[firstIndex]? = some (core.option.Option.Some firstTag) →
      armTags[secondIndex]? = some (core.option.Option.Some secondTag) →
      firstTag.val ≠ secondTag.val
  /-- No arm follows a catch-all wildcard (`None`). -/
  noArmAfterWildcard :
    ∀ (wildcardIndex laterIndex : Nat),
      wildcardIndex < laterIndex →
      armTags[wildcardIndex]? = some core.option.Option.None →
      armTags[laterIndex]? = none
  /-- If a catch-all wildcard arm appears, at least one variant was not yet
      covered by the arms before it. -/
  wildcardIsReachable :
    ∀ (wildcardIndex : Nat),
      armTags[wildcardIndex]? = some core.option.Option.None →
      ∃ (uncoveredVariant : Nat),
        uncoveredVariant < variantCount ∧
        ∀ (earlierIndex : Nat) (tag : Std.Usize),
          earlierIndex < wildcardIndex →
          armTags[earlierIndex]? = some (core.option.Option.Some tag) →
          tag.val ≠ uncoveredVariant

end BuriKernel.Verification.Exhaustiveness
