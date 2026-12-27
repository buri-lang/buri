import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Graph, Dominator, and Inhabitation Kernels

This file states the declarative mathematical specifications for
`buri_kernel::graph`, which is called directly by `middle::ir` (dominators)
and `semantics::resolve::constructible` (reachability / type inhabitation):

1. `IsIdomAncestor`: inductive ancestor relation along an immediate-dominator
   parent array `idom`.
2. `AllDepsInhabitedSpec`: every dependency index in `[startIdx, endIdx)` lies
   in bounds of `clauseDeps` and `inhabited` and is marked `true`.
3. `InductivelyInhabited`: least fixed point of Horn-clause type inhabitation —
   a type is inductively inhabited iff some clause with head `typeId` has every
   field dependency inductively inhabited.

Variable names are descriptive so readers unfamiliar with Lean can follow every
definition directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.graph

namespace BuriKernel.Verification.Graph

/-- `ancestor` is reachable from `node` by following zero or more parent edges
    in the immediate-dominator array `idom`. -/
inductive IsIdomAncestor (idom : List Std.Usize) : Nat → Nat → Prop where
  | refl (node : Nat) : IsIdomAncestor idom node node
  | step {node parent ancestor : Nat}
      (hInBounds : node < idom.length)
      (hParent : (idom[node]'hInBounds).val = parent)
      (hRest : IsIdomAncestor idom ancestor parent) :
      IsIdomAncestor idom ancestor node

/-- Pure lookup of `slice[idx]` with fallback `defaultVal`, matching
    `buri_kernel::graph::slice_get_usize_or`. -/
def sliceGetUsizeOrPure (slice : List Std.Usize) (idx defaultVal : Nat) : Nat :=
  if hIn : idx < slice.length then (slice[idx]'hIn).val else defaultVal

/-- Every dependency slot `depPos ∈ [startIdx, endIdx)` points to an in-bounds
    dependency in `clauseDeps` whose entry in `inhabited` is `true`. -/
def AllDepsInhabitedSpec
    (inhabited : List Bool) (clauseDeps : List Std.Usize)
    (startIdx endIdx : Nat) : Prop :=
  ∀ depPos : Nat, startIdx ≤ depPos → depPos < endIdx →
    ∃ (hDepIn : depPos < clauseDeps.length),
      ∃ (hTypeIn : (clauseDeps[depPos]'hDepIn).val < inhabited.length),
        inhabited[(clauseDeps[depPos]'hDepIn).val]'hTypeIn = true

/-- Least fixed point (finite inductive witness tree) of Horn-clause type
    inhabitation: `typeId` is inhabited if some clause `clauseIdx` has head
    `typeId` and every dependency in its CSR slice `[start, end)` is itself
    inductively inhabited. -/
inductive InductivelyInhabited
    (clauseHeads clauseDepOffsets clauseDeps : List Std.Usize) : Nat → Prop where
  | byClause (clauseIdx typeId : Nat)
      (hClauseIn : clauseIdx < clauseHeads.length)
      (hHead : (clauseHeads[clauseIdx]'hClauseIn).val = typeId)
      (hDepsInBounds :
        ∀ depPos : Nat,
          sliceGetUsizeOrPure clauseDepOffsets clauseIdx clauseDeps.length ≤ depPos →
          depPos < sliceGetUsizeOrPure clauseDepOffsets (clauseIdx + 1) clauseDeps.length →
          depPos < clauseDeps.length)
      (hAllDeps :
        ∀ (depPos : Nat)
          (hGe : sliceGetUsizeOrPure clauseDepOffsets clauseIdx clauseDeps.length ≤ depPos)
          (hLt : depPos < sliceGetUsizeOrPure clauseDepOffsets (clauseIdx + 1) clauseDeps.length),
          InductivelyInhabited clauseHeads clauseDepOffsets clauseDeps
            (clauseDeps[depPos]'(hDepsInBounds depPos hGe hLt)).val) :
      InductivelyInhabited clauseHeads clauseDepOffsets clauseDeps typeId

/-- Direct directed edge `src -> dst` in a flat CSR adjacency list
    `(adjOffsets, adjTargets)`. -/
def HasCsrEdge
    (adjOffsets adjTargets : List Std.Usize) (src dst : Nat) : Prop :=
  ∃ (edgeIdx : Nat) (hEdgeIn : edgeIdx < adjTargets.length),
    sliceGetUsizeOrPure adjOffsets src adjTargets.length ≤ edgeIdx ∧
    edgeIdx < sliceGetUsizeOrPure adjOffsets (src + 1) adjTargets.length ∧
    (adjTargets[edgeIdx]'hEdgeIn).val = dst

/-- Reflexive-transitive CSR reachability from an initial set of nodes. -/
inductive ReachableFromSet
    (adjOffsets adjTargets : List Std.Usize) (initial : Nat → Prop) : Nat → Prop where
  | base {node : Nat} (hInit : initial node) :
      ReachableFromSet adjOffsets adjTargets initial node
  | step {src dst : Nat}
      (hSrc : ReachableFromSet adjOffsets adjTargets initial src)
      (hEdge : HasCsrEdge adjOffsets adjTargets src dst) :
      ReachableFromSet adjOffsets adjTargets initial dst

end BuriKernel.Verification.Graph
