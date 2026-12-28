import BuriKernel.Verification.StencilCodecSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Stencil Codec Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.stencil_codec.*`), called directly by
`crates/stencil/src/compiler/backend/stencil/library.rs`:

1. `cursor_take_span_in_bounds`: returned `(start, next)` satisfies
   `start = pos`, `next = pos + n`, `next ≤ len`, and `0 < n → pos < next`.
2. `fit_takes_sound`: exact equivalence with `FitTakesSpec`.
3. `probe_next_in_bounds`: linear probe advancement always lands in `0..cap`
   for any power-of-two table `cap = 2^k` with `mask = cap - 1`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.stencil_codec
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.StencilCodec

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_option_some_inj {α : Type _} {a b : α}
    (hEq : (ok (some a) : RustM (Option α)) = ok (some b)) : a = b :=
  Option.some.inj (ok_val_inj hEq)

private theorem option_try_branch_some {α : Type _} (x : α) :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (some x) =
      ok (core.ops.control_flow.ControlFlow.Continue x) := rfl

private theorem option_try_branch_none {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (none : Option α) =
      ok (core.ops.control_flow.ControlFlow.Break (none : Option core.convert.Infallible)) := rfl

private theorem option_from_residual {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual α
      (none : Option core.convert.Infallible) = ok (none : Option α) := rfl

private theorem checked_add_usize_some {x y z : Std.Usize}
    (hAdd : core.num.Usize.checked_add x y = ok (some z)) :
    z.val = x.val + y.val := by
  simp only [core.num.Usize.checked_add, core.num.Usize.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_usize] at hAdd
  obtain ⟨⟨resVal, overflowed⟩, hOvOk, hAfterOv⟩ := rustm_bind_eq_ok hAdd
  have hPairEq := ok_val_inj hOvOk
  have hResEq : resVal = (UScalar.overflowing_add x y).1 := (Prod.mk.inj hPairEq).1.symm
  have hOvEq : overflowed = (UScalar.overflowing_add x y).2 := (Prod.mk.inj hPairEq).2.symm
  cases overflowed with
  | true => simp at hAfterOv
  | false =>
    simp at hAfterOv
    have hZEq : z = resVal := hAfterOv.symm
    have hNoOv : (UScalar.overflowing_add x y).2 = false := hOvEq.symm
    simp only [UScalar.overflowing_add, BitVec.uaddOverflow,
      decide_eq_false_iff_not] at hNoOv
    rw [hZEq, hResEq]
    change (x.bv + y.bv).toNat = x.bv.toNat + y.bv.toNat
    rw [BitVec.toNat_add]
    exact Nat.mod_eq_of_lt (Nat.lt_of_not_ge hNoOv)

/-- **Theorem 1 (`cursor_take_span_in_bounds`)**:
    Whenever `cursor_take_span pos n len` returns `ok (some (start, next))`,
    `start = pos`, `next = pos + n`, `next ≤ len`, and `n > 0 → pos < next`. -/
theorem cursor_take_span_in_bounds
    (pos n len start next : Std.Usize)
    (hSpan : cursor_take_span pos n len = ok (some (start, next))) :
    CursorTakeSpanValid pos n len start next := by
  unfold cursor_take_span at hSpan
  obtain ⟨oAdd, hAddOk, hSpan⟩ := rustm_bind_eq_ok hSpan
  cases oAdd with
  | none =>
    simp only [option_try_branch_none, option_from_residual, bind_ok] at hSpan
    cases ok_val_inj hSpan
  | some val =>
    simp only [option_try_branch_some, bind_ok] at hSpan
    have hValEq : val.val = pos.val + n.val := checked_add_usize_some hAddOk
    by_cases hLe : val ≤ len
    · simp only [hLe, ↓reduceIte] at hSpan
      have hPair := ok_option_some_inj hSpan
      have hStartEq : start = pos := (Prod.mk.inj hPair).1.symm
      have hNextEq : next = val := (Prod.mk.inj hPair).2.symm
      subst hStartEq; subst hNextEq
      unfold CursorTakeSpanValid
      have hLeVal : next.val ≤ len.val := hLe
      refine ⟨rfl, hValEq, hLeVal, ?_⟩
      intro hPos
      omega
    · simp only [hLe, ↓reduceIte] at hSpan
      cases ok_val_inj hSpan

/-- **Theorem 2 (`fit_takes_sound`)**:
    `fit_takes align below unscaled value` returns `true` iff `value` satisfies
    the exact stencil `imm12` / unscaled `imm9` encodability predicate. -/
theorem fit_takes_sound
    (align below unscaled value : Std.U64) (b : Bool)
    (hFit : fit_takes align below unscaled value = ok b) :
    b = true ↔ FitTakesSpec align below unscaled value := by
  unfold fit_takes at hFit
  simp only [lift, bind_ok] at hFit
  have hEq := ok_val_inj hFit
  subst hEq
  unfold FitTakesSpec
  simp only [Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
  have hAndZero : (value &&& align) = 0#u64 ↔ (value.bv &&& align.bv) = 0#64 := by
    constructor
    · intro h
      have hBv := congrArg UScalar.bv h
      simpa [UScalar.bv_and] using hBv
    · intro h
      have hEqBv : (value &&& align).bv = (0#u64).bv := by
        simpa [UScalar.bv_and] using h
      cases h1 : value &&& align with
      | mk bv1 =>
        rw [h1] at hEqBv
        change bv1 = 0#64 at hEqBv
        subst hEqBv
        rfl
  rw [hAndZero]
  exact Iff.rfl

/-- **Theorem 3 (`probe_next_in_bounds`)**:
    For any power-of-two table capacity `cap = 2 ^ k` with `mask = cap - 1`,
    `probe_next slot mask` always produces a slot index strictly below `cap`. -/
theorem probe_next_in_bounds
    (slot mask next : Std.Usize) (k : Nat)
    (hMask : mask.val = 2 ^ k - 1)
    (hStep : probe_next slot mask = ok next) :
    ProbeNextValid (2 ^ k) next := by
  unfold probe_next at hStep
  obtain ⟨inc, _, hStep⟩ := rustm_bind_eq_ok hStep
  have hNextEq : next = (inc &&& mask) := (ok_val_inj hStep).symm
  subst hNextEq
  unfold ProbeNextValid
  have hAndLe : (inc &&& mask).val ≤ mask.val := by
    change (inc.bv &&& mask.bv).toNat ≤ mask.bv.toNat
    rw [BitVec.toNat_and]
    exact Nat.and_le_right
  have hPowPos : 0 < 2 ^ k := Nat.two_pow_pos k
  omega

end BuriKernel.Verification.StencilCodec
