import BuriKernel.Verification.FuseSpec

/-!
# First-Principles Soundness Proofs for Buri's Shortcut-Fusion Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.fuse.*`) and on the list-combinator rewrite laws
that `crates/middle/src/compiler/middle/fuse.rs` applies:

1. `step_arg_index_sound`: `Map`/`Filter` place the step lambda at index 2;
   `Fold`/`Count`/`Any`/`All` place it at index 1.
2. `can_fuse_pair_sound`: `fuse.can_fuse_pair` agrees exactly with
   `CanFusePairSpec` (in particular, `Fold`/`Count`/`Any`/`All` are never
   accepted as producers, and `(Filter, Map)` / `(Map, Filter)` are rejected).
3. `fuse_map_map_semantics`: `map outer (map inner xs) = map (outer ∘ inner) xs`.
4. `fuse_filter_filter_semantics`:
   `filter outer (filter inner xs) = filter (fun x => inner x && outer x) xs`.
5. `fuse_fold_map_and_filter_semantics`: exact equivalence of `fold(map(...))`
   and `fold(filter(...))` with their fused single-pass folds.
6. `fuse_length_filter_eq_count`: `(filter keep xs).length = countP keep xs`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.fuse

namespace BuriKernel.Verification.Fuse

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-- Hax-extracted `fuse.step_arg_index` returns `2` for list producers
    (`Map`, `Filter`) and `1` for reducing consumers (`Fold`, `Count`, `Any`,
    `All`). -/
theorem step_arg_index_sound (combinator : Combinator) :
    step_arg_index combinator =
      ok (match combinator with
          | .Map | .Filter => 2#usize
          | .Fold | .Count | .Any | .All => 1#usize) := by
  cases combinator <;> rfl

/-- **Fusion Admissibility Theorem**: Hax-extracted `fuse.can_fuse_pair`
    returns `ok true` if and only if `producer` is a list producer (`Map` or
    `Filter`) and the pair is neither `(Filter, Map)` nor `(Map, Filter)`. -/
theorem can_fuse_pair_sound (consumer producer : Combinator) :
    can_fuse_pair consumer producer = ok true ↔ CanFusePairSpec consumer producer := by
  unfold can_fuse_pair is_list_producer CanFusePairSpec IsListProducerSpec
  cases consumer <;> cases producer <;>
    simp only [bind_ok, ↓reduceIte, Bool.false_eq_true, reduceCtorEq, not_false_eq_true,
      and_self, and_true, or_false, false_or, and_false, not_true_eq_false]
  all_goals
    constructor <;> intro hCond
  all_goals
    first
    | rfl
    | trivial
    | exact Bool.noConfusion (ok_bool_inj hCond)

/-- **Map-Map Fusion Soundness**: fusing `map(map(items, inner), outer)` into
    a single `map(items, outer ∘ inner)` preserves exact list output. -/
theorem fuse_map_map_semantics {Elem Mid Out : Type _}
    (innerStep : Elem → Mid) (outerStep : Mid → Out) (items : List Elem) :
    List.map outerStep (List.map innerStep items) =
      List.map (fun elem => outerStep (innerStep elem)) items := by
  induction items with
  | nil => rfl
  | cons headElem tailElems ih =>
    simp [List.map_cons, ih]

/-- **Filter-Filter Fusion Soundness**: fusing `filter(filter(items, inner), outer)`
    into a single `filter(items, fun x => inner x && outer x)` preserves exact
    list output and left-to-right short-circuit evaluation order. -/
theorem fuse_filter_filter_semantics {Elem : Type _}
    (innerPred outerPred : Elem → Bool) (items : List Elem) :
    List.filter outerPred (List.filter innerPred items) =
      List.filter (fun elem => innerPred elem && outerPred elem) items := by
  induction items with
  | nil => rfl
  | cons headElem tailElems ih =>
    cases hInner : innerPred headElem <;> cases hOuter : outerPred headElem <;>
      simp [hInner, hOuter, ih]

/-- **Fold-Map and Fold-Filter Fusion Soundness**: folding over a `map` or
    `filter` produces the exact same accumulator as folding directly over the
    source list with the composed step function. -/
theorem fuse_fold_map_and_filter_semantics {Elem Mid Acc : Type _}
    (mapStep : Elem → Mid) (filterPred : Elem → Bool)
    (foldMapStep : Acc → Mid → Acc) (foldFilterStep : Acc → Elem → Acc)
    (initAcc : Acc) (items : List Elem) :
    (List.foldl foldMapStep initAcc (List.map mapStep items) =
      List.foldl (fun acc elem => foldMapStep acc (mapStep elem)) initAcc items) ∧
    (List.foldl foldFilterStep initAcc (List.filter filterPred items) =
      List.foldl
        (fun acc elem => if filterPred elem then foldFilterStep acc elem else acc)
        initAcc items) := by
  constructor
  · induction items generalizing initAcc with
    | nil => rfl
    | cons headElem tailElems ih =>
      simp [List.map_cons, List.foldl_cons, ih]
  · induction items generalizing initAcc with
    | nil => rfl
    | cons headElem tailElems ih =>
      cases hKeep : filterPred headElem <;>
        simp [List.foldl_cons, hKeep, ih]

/-- **Length-of-Filter Fusion Soundness**: `filter(items, keep).length` equals
    `count(items, keep)` without building an intermediate list. -/
theorem fuse_length_filter_eq_count {Elem : Type _}
    (keepPred : Elem → Bool) (items : List Elem) :
    (List.filter keepPred items).length = List.countP keepPred items := by
  induction items with
  | nil => rfl
  | cons headElem tailElems ih =>
    cases hKeep : keepPred headElem <;>
      simp [List.countP_cons, hKeep, ih]

end BuriKernel.Verification.Fuse
