import BuriKernel.Verification.CrossingSpec

/-!
# First-Principles Soundness Proofs for Buri's JS-FFI Crossing Rules Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.crossing.*`), which is called directly by
`crates/semantics/src/compiler/semantics/crossing.rs`:

1. `classify_prim_sound`: `crossing.classify_prim` agrees exactly with the
   crossing table (`Char` and `Template` are rejected; `Bool`/`Str`/`F32`/`F64`/
   `I64`/`U64`/`I128`/`U128` cross as `Same`; narrower integer widths cross as
   `Widened`).
2. `option_payload_allowed_sound`: `Option<Option<T>>` and `Option<()>` are
   strictly rejected so JavaScript `undefined` is never ambiguous.
3. `result_crossing_allowed_sound`: `Result<T, E>` crosses if and only if it is
   in a whole answer position and `E = Str`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.cert buri_kernel.crossing

namespace BuriKernel.Verification.Crossing

private theorem ok_bool_inj {leftBool rightBool : Bool}
    (hEq : (ok leftBool : RustM Bool) = ok rightBool) :
    leftBool = rightBool := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

/-- Hax-extracted `crossing.classify_prim` matches `PrimCrossingSpec` on every
    Buri primitive type. -/
theorem classify_prim_sound (primType : PrimType) :
    classify_prim primType =
      ok (match PrimCrossingSpec primType with
          | none => core.option.Option.None
          | some crossingKind => core.option.Option.Some crossingKind) := by
  cases primType with
  | Int intKind => cases intKind <;> rfl
  | _ => rfl

/-- `Option<T>` is allowed to cross if and only if `T` is neither an `Option`
    nor `()`, preventing `Some(None)` and `Some(())` from colliding with `None`
    as JavaScript `undefined`. -/
theorem option_payload_allowed_sound
    (isInnerOption isInnerUnit : Bool) :
    option_payload_allowed isInnerOption isInnerUnit = ok true ↔
      isInnerOption = false ∧ isInnerUnit = false := by
  unfold option_payload_allowed
  cases isInnerOption <;> cases isInnerUnit <;>
    constructor <;> intro hCond
  · exact ⟨rfl, rfl⟩
  · rfl
  · cases ok_bool_inj hCond
  · cases hCond.2
  · cases ok_bool_inj hCond
  · cases hCond.1
  · cases ok_bool_inj hCond
  · cases hCond.1

/-- `Result<Ok, Err>` is allowed to cross if and only if it sits at a whole
    entry/method answer position and `Err = Str`. -/
theorem result_crossing_allowed_sound
    (isAnswerPosition isErrStr : Bool) :
    result_crossing_allowed isAnswerPosition isErrStr = ok true ↔
      isAnswerPosition = true ∧ isErrStr = true := by
  unfold result_crossing_allowed
  cases isAnswerPosition <;> cases isErrStr <;>
    constructor <;> intro hCond
  · cases ok_bool_inj hCond
  · cases hCond.1
  · cases ok_bool_inj hCond
  · cases hCond.1
  · cases ok_bool_inj hCond
  · cases hCond.2
  · exact ⟨rfl, rfl⟩
  · rfl

end BuriKernel.Verification.Crossing
