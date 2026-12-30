import BuriKernel.Verification.VerifyVcSpec
import BuriKernel.Verification.VerifyCoreProofs
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Core IR VC Kernel

Every theorem below proves soundness directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.verify_vc.*`):

1. `vc_fact_holds_from_sound`: every derived fact is mathematically entailed
   by `facts` under any satisfying `VcEnv`.
2. `vc_check_div_safe_sound`: elided division/remainder cannot divide by zero
   or trigger signed `MIN / -1` overflow.
3. `vc_check_arith_no_overflow_sound`: elided `+`, `-`, `*`, `/`, `%` stays
   within `VerifyIntRange kind` (and is division-safe for `/`, `%`).
4. `vc_check_bounds_safe_sound`: elided `list.at` index satisfies
   `0 ≤ env idx < env len`.
5. `vc_check_neg_no_overflow_sound`: elided unary `-` stays within
   `VerifyIntRange kind`.
6. `vc_step_op_sound`: every checked `VcOp` is safe (`OpSafe`) and preserves
   `FactsHold` across its big-step transition `EvalOp`.
7. `vc_check_program_sound` (headline theorem): every verified `VcNode` CFG
   program satisfies `ProgramSafeAndEnsures` (all elided checks safe +
   `ensures` postcondition holds on every non-trapping execution path).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.verify_core
open buri_kernel.verify_vc
open BuriKernel.Verification.VerifyCore
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.VerifyVc

/-! ## Section 1: Low-Level Primitives and Container Helpers -/

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem usize_eq_of_val_eq {x y : Std.Usize} (h : x.val = y.val) : x = y := by
  cases x; cases y
  congr 1
  exact BitVec.eq_of_toNat_eq h

private theorem iscalar_le_of_val_le {a b : Std.I128} (h : a.val ≤ b.val) : a ≤ b := by
  rw [IScalar.le_equiv]; exact h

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

private theorem usize_max_eq_pow : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

private theorem usize_saturating_add_one_val (x y : Std.Usize)
    (hLt : x.val < Usize.max)
    (hAdd : core.num.Usize.saturating_add x 1#usize = ok y) :
    y.val = x.val + 1 := by
  simp only [core.num.Usize.saturating_add, rust_primitives.arithmetic.saturating_add_usize,
    UScalar.saturating_add] at hAdd
  have hEq := ok_val_inj hAdd
  subst hEq
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  have hMaxEq : UScalar.max UScalarTy.Usize = Usize.max := by
    simp [UScalar.max, Usize.max, Usize.numBits, UScalarTy.numBits]
  have hPow := usize_max_eq_pow
  change (BitVec.ofNat UScalarTy.Usize.numBits
    (min (UScalar.max UScalarTy.Usize) (x.val + (1#usize : Std.Usize).val))).toNat = x.val + 1
  rw [hMaxEq, h1, BitVec.toNat_ofNat]
  have hMin : min Usize.max (x.val + 1) = x.val + 1 := by omega
  rw [hMin]
  exact Nat.mod_eq_of_lt (by omega)

private theorem usize_saturating_sub_one_val (x y : Std.Usize)
    (hPos : 0 < x.val)
    (hSub : core.num.Usize.saturating_sub x 1#usize = ok y) :
    y.val = x.val - 1 := by
  simp only [core.num.Usize.saturating_sub, rust_primitives.arithmetic.saturating_sub_usize,
    UScalar.saturating_sub] at hSub
  have hEq := ok_val_inj hSub
  subst hEq
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  have hPow := usize_max_eq_pow
  have hLt : x.val < 2 ^ UScalarTy.Usize.numBits := x.bv.isLt
  change (BitVec.ofNat UScalarTy.Usize.numBits
    (x.val - (1#usize : Std.Usize).val)).toNat = x.val - 1
  rw [h1, BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt (by omega)

private theorem vec_push_val {Elem : Type _} (v v' : alloc.vec.Vec Elem) (x : Elem)
    (hPush : alloc.vec.Vec.push v x = ok v') :
    v'.val = v.val ++ [x] :=
  (vec_push_succeeds v x).1 v' hPush

private theorem i128_checked_add_some {a b r : Std.I128}
    (h : core.num.I128.checked_add a b = ok (some r)) :
    r.val = a.val + b.val := by
  have hSum := interval_add_lo_sound a b r a.val b.val (Int.le_refl _) (Int.le_refl _) h
  have hSum2 := interval_add_hi_sound a b r a.val b.val (Int.le_refl _) (Int.le_refl _) h
  omega

private theorem i128_checked_sub_some {a b r : Std.I128}
    (h : core.num.I128.checked_sub a b = ok (some r)) :
    r.val = a.val - b.val := by
  have h1 := interval_sub_lo_sound a b r a.val b.val (Int.le_refl _) (Int.le_refl _) h
  have h2 := interval_sub_hi_sound a b r a.val b.val (Int.le_refl _) (Int.le_refl _) h
  omega

private theorem i128_checked_mul_some {x y z : Std.I128}
    (hMul : core.num.I128.checked_mul x y = ok (some z)) :
    z.val = x.val * y.val := by
  simp only [core.num.I128.checked_mul, core.num.I128.overflowing_mul,
    rust_primitives.arithmetic.overflowing_mul_i128] at hMul
  obtain ⟨⟨res, ov⟩, hOvOk, hAfter⟩ := rustm_bind_eq_ok hMul
  have hPair := ok_val_inj hOvOk
  have hRes := (Prod.mk.inj hPair).1.symm
  have hOv := (Prod.mk.inj hPair).2.symm
  cases ov with
  | true => simp at hAfter
  | false =>
    simp at hAfter
    have hZ : z = res := hAfter.symm
    have hNoOv := hOv.symm
    simp only [IScalarTy.numBits, decide_eq_false_iff_not, not_not] at hNoOv
    rw [hZ, hRes]
    change (BitVec.ofInt 128 (x.val * y.val)).toInt = x.val * y.val
    rw [BitVec.toInt_ofInt]
    exact Int.bmod_eq_of_le (by omega) (by omega)

private theorem i128_checked_neg_some {a r : Std.I128}
    (h : core.num.I128.checked_sub 0#i128 a = ok (some r)) :
    r.val = -a.val := by
  have hSub := i128_checked_sub_some h
  have h0 : (0#i128 : Std.I128).val = 0 := by decide
  omega

private theorem max_i128_spec (a b r : Std.I128)
    (h : max_i128 a b = ok r) :
    (r = a ∨ r = b) ∧ a.val ≤ r.val ∧ b.val ≤ r.val := by
  unfold max_i128 at h
  by_cases hGe : a >= b
  · simp only [hGe, ↓reduceIte] at h
    have hEq := ok_val_inj h
    subst hEq
    have hLe : b ≤ a := hGe
    rw [IScalar.le_equiv] at hLe
    exact ⟨Or.inl rfl, Int.le_refl _, hLe⟩
  · simp only [hGe, ↓reduceIte] at h
    have hEq := ok_val_inj h
    subst hEq
    have hNotLe : ¬ (b.val ≤ a.val) := fun hLe => hGe (iscalar_le_of_val_le hLe)
    exact ⟨Or.inr rfl, by omega, Int.le_refl _⟩

private theorem min_i128_spec (a b r : Std.I128)
    (h : min_i128 a b = ok r) :
    (r = a ∨ r = b) ∧ r.val ≤ a.val ∧ r.val ≤ b.val := by
  unfold min_i128 at h
  by_cases hLe : a <= b
  · simp only [hLe, ↓reduceIte] at h
    have hEq := ok_val_inj h
    subst hEq
    rw [IScalar.le_equiv] at hLe
    exact ⟨Or.inl rfl, Int.le_refl _, hLe⟩
  · simp only [hLe, ↓reduceIte] at h
    have hEq := ok_val_inj h
    subst hEq
    have hNotLe : ¬ (a.val ≤ b.val) := fun hL => hLe (iscalar_le_of_val_le hL)
    exact ⟨Or.inr rfl, by omega, Int.le_refl _⟩

private theorem tighten_lo_sound {x : Int}
    (cur cand res : core.option.Option Std.I128)
    (hCur : ∀ a, cur = some a → a.val ≤ x)
    (hCand : ∀ b, cand = some b → b.val ≤ x)
    (hRes : tighten_lo cur cand = ok res) :
    ∀ r, res = some r → r.val ≤ x := by
  unfold tighten_lo at hRes
  cases cur with
  | none =>
    cases cand with
    | none =>
      have hEq := ok_val_inj hRes; subst hEq; intro r hR; cases hR
    | some b =>
      have hEq := ok_val_inj hRes; subst hEq; intro r hR
      cases Option.some.inj hR; exact hCand b rfl
  | some a =>
    cases cand with
    | none =>
      have hEq := ok_val_inj hRes; subst hEq; intro r hR
      cases Option.some.inj hR; exact hCur a rfl
    | some b =>
      obtain ⟨m, hMax, hOk⟩ := rustm_bind_eq_ok hRes
      have hEq := ok_val_inj hOk; subst hEq
      intro r hR; cases Option.some.inj hR
      rcases (max_i128_spec a b m hMax).1 with hMa | hMb
      · rw [hMa]; exact hCur a rfl
      · rw [hMb]; exact hCand b rfl

private theorem tighten_hi_sound {x : Int}
    (cur cand res : core.option.Option Std.I128)
    (hCur : ∀ a, cur = some a → x ≤ a.val)
    (hCand : ∀ b, cand = some b → x ≤ b.val)
    (hRes : tighten_hi cur cand = ok res) :
    ∀ r, res = some r → x ≤ r.val := by
  unfold tighten_hi at hRes
  cases cur with
  | none =>
    cases cand with
    | none =>
      have hEq := ok_val_inj hRes; subst hEq; intro r hR; cases hR
    | some b =>
      have hEq := ok_val_inj hRes; subst hEq; intro r hR
      cases Option.some.inj hR; exact hCand b rfl
  | some a =>
    cases cand with
    | none =>
      have hEq := ok_val_inj hRes; subst hEq; intro r hR
      cases Option.some.inj hR; exact hCur a rfl
    | some b =>
      obtain ⟨m, hMin, hOk⟩ := rustm_bind_eq_ok hRes
      have hEq := ok_val_inj hOk; subst hEq
      intro r hR; cases Option.some.inj hR
      rcases (min_i128_spec a b m hMin).1 with hMa | hMb
      · rw [hMa]; exact hCur a rfl
      · rw [hMb]; exact hCand b rfl

private theorem i128_eq_true {a b : Std.I128}
    (h : core.I128.Insts.CoreCmpPartialEqI128.eq a b = ok true) : a = b := by
  have hBeq : (a == b) = true := ok_val_inj h
  exact eq_of_beq hBeq

private theorem usize_eq_true {a b : Std.Usize}
    (h : core.Usize.Insts.CoreCmpPartialEqUsize.eq a b = ok true) : a = b := by
  have hBeq : (a == b) = true := ok_val_inj h
  exact eq_of_beq hBeq

private theorem fail_ne_ok {α : Type _} {e : Error} {x : α}
    (h : (fail e : RustM α) = ok x) : False := by
  have hCheck := congrArg Option.ofRustM h
  simp [Option.ofRustM, RustM.fail_eq_vis, RustM.match.vis, RustM.match.ok] at hCheck

private theorem vcFact_eq_true_iff (a b : VcFact)
    (hEq : VcFact.Insts.CoreCmpPartialEqVcFact.eq a b = ok true) :
    a = b := by
  unfold VcFact.Insts.CoreCmpPartialEqVcFact.eq at hEq
  cases a <;> cases b <;> dsimp only at hEq <;> split at hEq
  all_goals try (exact False.elim (fail_ne_ok hEq))
  all_goals try (exact absurd (ok_val_inj hEq) (by decide))
  · -- Bounds
    obtain ⟨b1, h1, hEq⟩ := rustm_bind_eq_ok hEq
    cases b1 with
    | false => exact absurd (ok_val_inj hEq) (by decide)
    | true =>
      simp only [↓reduceIte] at hEq
      obtain ⟨b2, h2, hEq⟩ := rustm_bind_eq_ok hEq
      cases b2 with
      | false => exact absurd (ok_val_inj hEq) (by decide)
      | true =>
        simp only [↓reduceIte] at hEq
        rw [i128_eq_true h1, i128_eq_true h2, usize_eq_true hEq]
  · -- NeConst
    obtain ⟨b1, h1, hEq⟩ := rustm_bind_eq_ok hEq
    cases b1 with
    | false => exact absurd (ok_val_inj hEq) (by decide)
    | true =>
      simp only [↓reduceIte] at hEq
      rw [i128_eq_true h1, usize_eq_true hEq]
  · -- LtVar
    obtain ⟨b1, h1, hEq⟩ := rustm_bind_eq_ok hEq
    cases b1 with
    | false => exact absurd (ok_val_inj hEq) (by decide)
    | true =>
      simp only [↓reduceIte] at hEq
      rw [usize_eq_true h1, usize_eq_true hEq]
  · -- LeVar
    obtain ⟨b1, h1, hEq⟩ := rustm_bind_eq_ok hEq
    cases b1 with
    | false => exact absurd (ok_val_inj hEq) (by decide)
    | true =>
      simp only [↓reduceIte] at hEq
      rw [usize_eq_true h1, usize_eq_true hEq]
  · -- EqVar
    obtain ⟨b1, h1, hEq⟩ := rustm_bind_eq_ok hEq
    cases b1 with
    | false => exact absurd (ok_val_inj hEq) (by decide)
    | true =>
      simp only [↓reduceIte] at hEq
      rw [usize_eq_true h1, usize_eq_true hEq]
  · -- DiffLe
    obtain ⟨b1, h1, hEq⟩ := rustm_bind_eq_ok hEq
    cases b1 with
    | false => exact absurd (ok_val_inj hEq) (by decide)
    | true =>
      simp only [↓reduceIte] at hEq
      obtain ⟨b2, h2, hEq⟩ := rustm_bind_eq_ok hEq
      cases b2 with
      | false => exact absurd (ok_val_inj hEq) (by decide)
      | true =>
        simp only [↓reduceIte] at hEq
        rw [i128_eq_true h1, usize_eq_true h2, usize_eq_true hEq]

private theorem fact_mentions_var_false_preserves (env : VcEnv) (f : VcFact)
    (dst : Std.Usize) (v : Int)
    (hNot : fact_mentions_var f dst = ok false)
    (hHold : FactHolds env f) :
    FactHolds (envUpdate env dst.val v) f := by
  unfold fact_mentions_var at hNot
  cases f with
  | Bounds var lo hi =>
    have hFalse := ok_val_inj hNot
    have hNe : var ≠ dst := of_decide_eq_false hFalse
    have hNeVal : var.val ≠ dst.val := fun h => hNe (usize_eq_of_val_eq h)
    simpa [FactHolds, envUpdate, hNeVal] using hHold
  | NeConst var val =>
    have hFalse := ok_val_inj hNot
    have hNe : var ≠ dst := of_decide_eq_false hFalse
    have hNeVal : var.val ≠ dst.val := fun h => hNe (usize_eq_of_val_eq h)
    simpa [FactHolds, envUpdate, hNeVal] using hHold
  | LtVar lhs rhs =>
    have hFalse := ok_val_inj hNot
    rw [Bool.or_eq_false_iff] at hFalse
    have hL : lhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.1) (usize_eq_of_val_eq h)
    have hR : rhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.2) (usize_eq_of_val_eq h)
    simpa [FactHolds, envUpdate, hL, hR] using hHold
  | LeVar lhs rhs =>
    have hFalse := ok_val_inj hNot
    rw [Bool.or_eq_false_iff] at hFalse
    have hL : lhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.1) (usize_eq_of_val_eq h)
    have hR : rhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.2) (usize_eq_of_val_eq h)
    simpa [FactHolds, envUpdate, hL, hR] using hHold
  | EqVar lhs rhs =>
    have hFalse := ok_val_inj hNot
    rw [Bool.or_eq_false_iff] at hFalse
    have hL : lhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.1) (usize_eq_of_val_eq h)
    have hR : rhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.2) (usize_eq_of_val_eq h)
    simpa [FactHolds, envUpdate, hL, hR] using hHold
  | DiffLe lhs rhs offset =>
    have hFalse := ok_val_inj hNot
    rw [Bool.or_eq_false_iff] at hFalse
    have hL : lhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.1) (usize_eq_of_val_eq h)
    have hR : rhs.val ≠ dst.val := fun h => (of_decide_eq_false hFalse.2) (usize_eq_of_val_eq h)
    simpa [FactHolds, envUpdate, hL, hR] using hHold

private theorem push_opt_fact_sound (env : VcEnv)
    (facts out : alloc.vec.Vec VcFact) (opt : core.option.Option VcFact)
    (hFacts : FactsHold env facts.val)
    (hOpt : ∀ f, opt = some f → FactHolds env f)
    (hPush : push_opt_fact facts opt = ok out) :
    FactsHold env out.val := by
  unfold push_opt_fact at hPush
  cases opt with
  | none =>
    have hEq := ok_val_inj hPush; subst hEq; exact hFacts
  | some f =>
    have hVal := vec_push_val facts out f hPush
    intro g hMem
    rw [hVal, List.mem_append, List.mem_singleton] at hMem
    rcases hMem with hOld | hEq
    · exact hFacts g hOld
    · rw [hEq]; exact hOpt f rfl

private theorem clone_facts_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize) (out res : alloc.vec.Vec VcFact),
      facts.val.length - idx.val = k →
      FactsHold env out.val →
      clone_facts_loop idx facts out = ok res →
      FactsHold env res.val := by
  intro k
  induction k with
  | zero =>
    intro idx out res hK hOut hLoop
    unfold clone_facts_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold clone_facts_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := ok_val_inj hCont; subst hEq
      exact hOut
  | succ k ih =>
    intro idx out res hK hOut hLoop
    unfold clone_facts_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold clone_facts_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      obtain ⟨out1, hPush, hBody⟩ := rustm_bind_eq_ok hBody
      obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
      have hOut1 : FactsHold env out1.val := by
        have hVal := vec_push_val out out1 (facts.val[idx.val]'hIn) hPush
        intro g hMem
        rw [hVal, List.mem_append, List.mem_singleton] at hMem
        rcases hMem with hOld | hEq
        · exact hOut g hOld
        · rw [hEq]; exact hFacts _ (List.getElem_mem hIn)
      exact ih idx1 out1 res (by omega) hOut1 hCont
    · omega

private theorem clone_facts_sound (env : VcEnv) (facts : Slice VcFact) (out : alloc.vec.Vec VcFact)
    (hFacts : FactsHold env facts.val)
    (hClone : clone_facts facts = ok out) :
    FactsHold env out.val := by
  unfold clone_facts at hClone
  obtain ⟨len, _, hClone⟩ := rustm_bind_eq_ok hClone
  rw [vec_with_capacity_eq, bind_ok] at hClone
  have hEmpty : FactsHold env (emptyVec VcFact).val := by
    intro f hMem; simp [emptyVec] at hMem
  exact clone_facts_loop_sound env facts hFacts (facts.val.length - (0#usize : Std.Usize).val)
    0#usize (emptyVec VcFact) out rfl hEmpty hClone

private theorem filter_facts_without_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (dst : Std.Usize) (v : Int) (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize) (out res : alloc.vec.Vec VcFact),
      facts.val.length - idx.val = k →
      FactsHold (envUpdate env dst.val v) out.val →
      filter_facts_without_loop idx facts dst out = ok res →
      FactsHold (envUpdate env dst.val v) res.val := by
  intro k
  induction k with
  | zero =>
    intro idx out res hK hOut hLoop
    unfold filter_facts_without_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold filter_facts_without_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := ok_val_inj hCont; subst hEq
      exact hOut
  | succ k ih =>
    intro idx out res hK hOut hLoop
    unfold filter_facts_without_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold filter_facts_without_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      obtain ⟨b, hMent, hBody⟩ := rustm_bind_eq_ok hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      cases b with
      | true =>
        simp only [↓reduceIte] at hBody
        obtain ⟨out1, hOutEq, hBody⟩ := rustm_bind_eq_ok hBody
        have hOutEq' := ok_val_inj hOutEq; subst hOutEq'
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        exact ih idx1 out res (by omega) hOut hCont
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hBody
        obtain ⟨out1, hPush, hBody⟩ := rustm_bind_eq_ok hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        have hOut1 : FactsHold (envUpdate env dst.val v) out1.val := by
          have hVal := vec_push_val out out1 (facts.val[idx.val]'hIn) hPush
          intro g hMem
          rw [hVal, List.mem_append, List.mem_singleton] at hMem
          rcases hMem with hOld | hEq
          · exact hOut g hOld
          · rw [hEq]
            exact fact_mentions_var_false_preserves env _ dst v hMent
              (hFacts _ (List.getElem_mem hIn))
        exact ih idx1 out1 res (by omega) hOut1 hCont
    · omega

private theorem filter_facts_without_sound (env : VcEnv) (facts : Slice VcFact)
    (dst : Std.Usize) (out : alloc.vec.Vec VcFact) (v : Int)
    (hFacts : FactsHold env facts.val)
    (hFilt : filter_facts_without facts dst = ok out) :
    FactsHold (envUpdate env dst.val v) out.val := by
  unfold filter_facts_without at hFilt
  obtain ⟨len, _, hFilt⟩ := rustm_bind_eq_ok hFilt
  rw [vec_with_capacity_eq, bind_ok] at hFilt
  have hEmpty : FactsHold (envUpdate env dst.val v) (emptyVec VcFact).val := by
    intro f hMem; simp [emptyVec] at hMem
  exact filter_facts_without_loop_sound env facts dst v hFacts
    (facts.val.length - (0#usize : Std.Usize).val)
    0#usize (emptyVec VcFact) out rfl hEmpty hFilt

private theorem vc_contains_fact_loop_sound (env : VcEnv) (facts : Slice VcFact) (target : VcFact)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize),
      facts.val.length - idx.val = k →
      vc_contains_fact_loop idx facts target = ok true →
      FactHolds env target := by
  intro k
  induction k with
  | zero =>
    intro idx hK hLoop
    unfold vc_contains_fact_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_contains_fact_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      exact absurd (ok_val_inj hCont) (by decide)
  | succ k ih =>
    intro idx hK hLoop
    unfold vc_contains_fact_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_contains_fact_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      obtain ⟨b, hEqF, hBody⟩ := rustm_bind_eq_ok hBody
      cases b with
      | true =>
        have hEq := vcFact_eq_true_iff _ _ hEqF
        rw [← hEq]
        exact hFacts _ (List.getElem_mem hIn)
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdxLtMax : idx.val < Usize.max := by
          have hLenLe := facts.property; omega
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        exact ih idx1 (by omega) hCont
    · omega

private theorem vc_contains_fact_sound (env : VcEnv) (facts : Slice VcFact) (target : VcFact)
    (hFacts : FactsHold env facts.val)
    (hHas : vc_contains_fact facts target = ok true) :
    FactHolds env target :=
  vc_contains_fact_loop_sound env facts target hFacts
    (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hHas

/-! ## Section 2: Bound Derivation and Contradiction Soundness -/

private theorem vc_direct_lo_loop_sound (env : VcEnv) (facts : Slice VcFact) (var : Std.Usize)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize) (acc res : core.option.Option Std.I128),
      facts.val.length - idx.val = k →
      (∀ a, acc = some a → a.val ≤ env var.val) →
      vc_direct_lo_loop idx facts var acc = ok res →
      ∀ r, res = some r → r.val ≤ env var.val := by
  intro k
  induction k with
  | zero =>
    intro idx acc res hK hAcc hLoop
    unfold vc_direct_lo_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_direct_lo_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := ok_val_inj hCont; subst hEq
      exact hAcc
  | succ k ih =>
    intro idx acc res hK hAcc hLoop
    unfold vc_direct_lo_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_direct_lo_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      obtain ⟨acc1, hStepAcc, hBody⟩ := rustm_bind_eq_ok hBody
      obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
      have hAcc1 : ∀ a, acc1 = some a → a.val ≤ env var.val := by
        cases hF : facts.val[idx.val]'hIn with
        | Bounds v lo hi =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          by_cases hV : v = var
          · subst hV
            simp only [↓reduceIte] at hStepAcc
            exact tighten_lo_sound acc (some lo) acc1 hAcc
              (fun b hB => by cases Option.some.inj hB; exact hHold.1) hStepAcc
          · simp only [hV, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | NeConst _ _ | LtVar _ _ | LeVar _ _ | EqVar _ _ | DiffLe _ _ _ =>
          rw [hF] at hStepAcc
          have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
      exact ih idx1 acc1 res (by omega) hAcc1 hCont
    · omega

private theorem vc_direct_lo_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (lo : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hLo : vc_direct_lo facts var = ok (some lo)) :
    lo.val ≤ env var.val :=
  vc_direct_lo_loop_sound env facts var hFacts
    (facts.val.length - (0#usize : Std.Usize).val) 0#usize none (some lo) rfl
    (fun _ h => by cases h) hLo lo rfl

private theorem vc_direct_hi_loop_sound (env : VcEnv) (facts : Slice VcFact) (var : Std.Usize)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize) (acc res : core.option.Option Std.I128),
      facts.val.length - idx.val = k →
      (∀ a, acc = some a → env var.val ≤ a.val) →
      vc_direct_hi_loop idx facts var acc = ok res →
      ∀ r, res = some r → env var.val ≤ r.val := by
  intro k
  induction k with
  | zero =>
    intro idx acc res hK hAcc hLoop
    unfold vc_direct_hi_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_direct_hi_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := ok_val_inj hCont; subst hEq
      exact hAcc
  | succ k ih =>
    intro idx acc res hK hAcc hLoop
    unfold vc_direct_hi_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_direct_hi_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      obtain ⟨acc1, hStepAcc, hBody⟩ := rustm_bind_eq_ok hBody
      obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
      have hAcc1 : ∀ a, acc1 = some a → env var.val ≤ a.val := by
        cases hF : facts.val[idx.val]'hIn with
        | Bounds v lo hi =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          by_cases hV : v = var
          · subst hV
            simp only [↓reduceIte] at hStepAcc
            exact tighten_hi_sound acc (some hi) acc1 hAcc
              (fun b hB => by cases Option.some.inj hB; exact hHold.2) hStepAcc
          · simp only [hV, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | NeConst _ _ | LtVar _ _ | LeVar _ _ | EqVar _ _ | DiffLe _ _ _ =>
          rw [hF] at hStepAcc
          have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
      exact ih idx1 acc1 res (by omega) hAcc1 hCont
    · omega

private theorem vc_direct_hi_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (hi : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hHi : vc_direct_hi facts var = ok (some hi)) :
    env var.val ≤ hi.val :=
  vc_direct_hi_loop_sound env facts var hFacts
    (facts.val.length - (0#usize : Std.Usize).val) 0#usize none (some hi) rfl
    (fun _ h => by cases h) hHi hi rfl

private theorem vc_var_lo_loop_sound (env : VcEnv) (facts : Slice VcFact) (var : Std.Usize)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize) (acc res : core.option.Option Std.I128),
      facts.val.length - idx.val = k →
      (∀ a, acc = some a → a.val ≤ env var.val) →
      vc_var_lo_loop idx facts var acc = ok res →
      ∀ r, res = some r → r.val ≤ env var.val := by
  intro k
  induction k with
  | zero =>
    intro idx acc res hK hAcc hLoop
    unfold vc_var_lo_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_var_lo_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := ok_val_inj hCont; subst hEq
      exact hAcc
  | succ k ih =>
    intro idx acc res hK hAcc hLoop
    unfold vc_var_lo_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_var_lo_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      obtain ⟨accNext, hStepAcc, hBody⟩ := rustm_bind_eq_ok hBody
      obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
      have hAccNext : ∀ a, accNext = some a → a.val ≤ env var.val := by
        cases hF : facts.val[idx.val]'hIn with
        | Bounds _ _ _ | NeConst _ _ =>
          rw [hF] at hStepAcc
          have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | EqVar lhs rhs =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hEqH : env lhs.val = env rhs.val := hHold
          obtain ⟨acc1, hStep1, hStepAcc⟩ := rustm_bind_eq_ok hStepAcc
          have hAcc1 : ∀ a, acc1 = some a → a.val ≤ env var.val := by
            by_cases hL : lhs = var
            · subst hL
              simp only [↓reduceIte] at hStep1
              obtain ⟨o, hDir, hT⟩ := rustm_bind_eq_ok hStep1
              exact tighten_lo_sound acc o acc1 hAcc
                (fun b hB => by
                  rw [hB] at hDir
                  have := vc_direct_lo_sound env facts rhs b hFacts hDir
                  omega) hT
            · simp only [hL, ↓reduceIte] at hStep1
              have hEq := ok_val_inj hStep1; subst hEq; exact hAcc
          by_cases hR : rhs = var
          · subst hR
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hT⟩ := rustm_bind_eq_ok hStepAcc
            exact tighten_lo_sound acc1 o accNext hAcc1
              (fun b hB => by
                rw [hB] at hDir
                have := vc_direct_lo_sound env facts lhs b hFacts hDir
                omega) hT
          · simp only [hR, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc1
        | LeVar lhs rhs =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hLeH : env lhs.val ≤ env rhs.val := hHold
          by_cases hR : rhs = var
          · subst hR
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hT⟩ := rustm_bind_eq_ok hStepAcc
            exact tighten_lo_sound acc o accNext hAcc
              (fun b hB => by
                rw [hB] at hDir
                have := vc_direct_lo_sound env facts lhs b hFacts hDir
                omega) hT
          · simp only [hR, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | LtVar lhs rhs =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hLtH : env lhs.val < env rhs.val := hHold
          by_cases hR : rhs = var
          · subst hR
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hStepAcc⟩ := rustm_bind_eq_ok hStepAcc
            cases o with
            | none =>
              have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
            | some l =>
              obtain ⟨o1, hAdd1, hT⟩ := rustm_bind_eq_ok hStepAcc
              have hL := vc_direct_lo_sound env facts lhs l hFacts hDir
              have h1 : (1#i128 : Std.I128).val = 1 := by decide
              exact tighten_lo_sound acc o1 accNext hAcc
                (fun b hB => by
                  rw [hB] at hAdd1
                  have hVal := i128_checked_add_some hAdd1
                  omega) hT
          · simp only [hR, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | DiffLe lhs rhs offset =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hDiffH : env lhs.val - env rhs.val ≤ offset.val := hHold
          by_cases hR : rhs = var
          · subst hR
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hStepAcc⟩ := rustm_bind_eq_ok hStepAcc
            cases o with
            | none =>
              have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
            | some l =>
              obtain ⟨o1, hSub1, hT⟩ := rustm_bind_eq_ok hStepAcc
              have hL := vc_direct_lo_sound env facts lhs l hFacts hDir
              exact tighten_lo_sound acc o1 accNext hAcc
                (fun b hB => by
                  rw [hB] at hSub1
                  have hVal := i128_checked_sub_some hSub1
                  omega) hT
          · simp only [hR, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
      exact ih idx1 accNext res (by omega) hAccNext hCont
    · omega

private theorem vc_var_lo_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (lo : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hLo : vc_var_lo facts var = ok (some lo)) :
    lo.val ≤ env var.val := by
  unfold vc_var_lo at hLo
  obtain ⟨acc0, hDir, hLoop⟩ := rustm_bind_eq_ok hLo
  have hAcc0 : ∀ a, acc0 = some a → a.val ≤ env var.val := by
    intro a hA; rw [hA] at hDir; exact vc_direct_lo_sound env facts var a hFacts hDir
  exact vc_var_lo_loop_sound env facts var hFacts
    (facts.val.length - (0#usize : Std.Usize).val) 0#usize acc0 (some lo) rfl hAcc0 hLoop lo rfl

private theorem vc_var_hi_loop_sound (env : VcEnv) (facts : Slice VcFact) (var : Std.Usize)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize) (acc res : core.option.Option Std.I128),
      facts.val.length - idx.val = k →
      (∀ a, acc = some a → env var.val ≤ a.val) →
      vc_var_hi_loop idx facts var acc = ok res →
      ∀ r, res = some r → env var.val ≤ r.val := by
  intro k
  induction k with
  | zero =>
    intro idx acc res hK hAcc hLoop
    unfold vc_var_hi_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_var_hi_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := ok_val_inj hCont; subst hEq
      exact hAcc
  | succ k ih =>
    intro idx acc res hK hAcc hLoop
    unfold vc_var_hi_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_var_hi_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      obtain ⟨accNext, hStepAcc, hBody⟩ := rustm_bind_eq_ok hBody
      obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
      have hAccNext : ∀ a, accNext = some a → env var.val ≤ a.val := by
        cases hF : facts.val[idx.val]'hIn with
        | Bounds _ _ _ | NeConst _ _ =>
          rw [hF] at hStepAcc
          have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | EqVar lhs rhs =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hEqH : env lhs.val = env rhs.val := hHold
          obtain ⟨acc1, hStep1, hStepAcc⟩ := rustm_bind_eq_ok hStepAcc
          have hAcc1 : ∀ a, acc1 = some a → env var.val ≤ a.val := by
            by_cases hL : lhs = var
            · subst hL
              simp only [↓reduceIte] at hStep1
              obtain ⟨o, hDir, hT⟩ := rustm_bind_eq_ok hStep1
              exact tighten_hi_sound acc o acc1 hAcc
                (fun b hB => by
                  rw [hB] at hDir
                  have := vc_direct_hi_sound env facts rhs b hFacts hDir
                  omega) hT
            · simp only [hL, ↓reduceIte] at hStep1
              have hEq := ok_val_inj hStep1; subst hEq; exact hAcc
          by_cases hR : rhs = var
          · subst hR
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hT⟩ := rustm_bind_eq_ok hStepAcc
            exact tighten_hi_sound acc1 o accNext hAcc1
              (fun b hB => by
                rw [hB] at hDir
                have := vc_direct_hi_sound env facts lhs b hFacts hDir
                omega) hT
          · simp only [hR, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc1
        | LeVar lhs rhs =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hLeH : env lhs.val ≤ env rhs.val := hHold
          by_cases hL : lhs = var
          · subst hL
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hT⟩ := rustm_bind_eq_ok hStepAcc
            exact tighten_hi_sound acc o accNext hAcc
              (fun b hB => by
                rw [hB] at hDir
                have := vc_direct_hi_sound env facts rhs b hFacts hDir
                omega) hT
          · simp only [hL, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | LtVar lhs rhs =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hLtH : env lhs.val < env rhs.val := hHold
          by_cases hL : lhs = var
          · subst hL
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hStepAcc⟩ := rustm_bind_eq_ok hStepAcc
            cases o with
            | none =>
              have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
            | some h =>
              obtain ⟨o1, hSub1, hT⟩ := rustm_bind_eq_ok hStepAcc
              have hH := vc_direct_hi_sound env facts rhs h hFacts hDir
              have h1 : (1#i128 : Std.I128).val = 1 := by decide
              exact tighten_hi_sound acc o1 accNext hAcc
                (fun b hB => by
                  rw [hB] at hSub1
                  have hVal := i128_checked_sub_some hSub1
                  omega) hT
          · simp only [hL, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
        | DiffLe lhs rhs offset =>
          rw [hF] at hStepAcc hHold
          dsimp only at hStepAcc
          have hDiffH : env lhs.val - env rhs.val ≤ offset.val := hHold
          by_cases hL : lhs = var
          · subst hL
            simp only [↓reduceIte] at hStepAcc
            obtain ⟨o, hDir, hStepAcc⟩ := rustm_bind_eq_ok hStepAcc
            cases o with
            | none =>
              have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
            | some h =>
              obtain ⟨o1, hAdd1, hT⟩ := rustm_bind_eq_ok hStepAcc
              have hH := vc_direct_hi_sound env facts rhs h hFacts hDir
              exact tighten_hi_sound acc o1 accNext hAcc
                (fun b hB => by
                  rw [hB] at hAdd1
                  have hVal := i128_checked_add_some hAdd1
                  omega) hT
          · simp only [hL, ↓reduceIte] at hStepAcc
            have hEq := ok_val_inj hStepAcc; subst hEq; exact hAcc
      exact ih idx1 accNext res (by omega) hAccNext hCont
    · omega

private theorem vc_var_hi_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (hi : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hHi : vc_var_hi facts var = ok (some hi)) :
    env var.val ≤ hi.val := by
  unfold vc_var_hi at hHi
  obtain ⟨acc0, hDir, hLoop⟩ := rustm_bind_eq_ok hHi
  have hAcc0 : ∀ a, acc0 = some a → env var.val ≤ a.val := by
    intro a hA; rw [hA] at hDir; exact vc_direct_hi_sound env facts var a hFacts hDir
  exact vc_var_hi_loop_sound env facts var hFacts
    (facts.val.length - (0#usize : Std.Usize).val) 0#usize acc0 (some hi) rfl hAcc0 hLoop hi rfl

private theorem vc_var_bounds_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (lo hi : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hB : vc_var_bounds facts var = ok (some (lo, hi))) :
    lo.val ≤ env var.val ∧ env var.val ≤ hi.val := by
  unfold vc_var_bounds at hB
  obtain ⟨o1, hLo, hB⟩ := rustm_bind_eq_ok hB
  obtain ⟨o2, hHi, hB⟩ := rustm_bind_eq_ok hB
  cases o1 with
  | none => cases o2 <;> cases ok_val_inj hB
  | some l =>
    cases o2 with
    | none => cases ok_val_inj hB
    | some h =>
      have hEq := Option.some.inj (ok_val_inj hB)
      have hL := (Prod.mk.inj hEq).1; have hH := (Prod.mk.inj hEq).2
      subst hL; subst hH
      exact ⟨vc_var_lo_sound env facts var l hFacts hLo,
             vc_var_hi_sound env facts var h hFacts hHi⟩

private theorem vc_var_const_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (c : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hC : vc_var_const facts var = ok (some c)) :
    env var.val = c.val := by
  unfold vc_var_const at hC
  obtain ⟨o, hB, hC⟩ := rustm_bind_eq_ok hC
  cases o with
  | none => cases ok_val_inj hC
  | some p =>
    rcases p with ⟨lo, hi⟩
    dsimp only at hC
    by_cases hEqLH : lo = hi
    · subst hEqLH
      simp at hC
      subst hC
      have ⟨h1, h2⟩ := vc_var_bounds_sound env facts var lo lo hFacts hB
      omega
    · simp [hEqLH] at hC

private theorem slice_len_val {α : Type _} (s : Slice α) (len : Std.Usize)
    (hLen : core.slice.Slice.len s = ok len) :
    len.val = s.val.length := by
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hLen
  have hEq := ok_val_inj hLen
  subst hEq
  rfl

private theorem vc_has_contradiction_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize),
      facts.val.length - idx.val = k →
      vc_has_contradiction_loop facts idx = ok true →
      False := by
  intro k
  induction k with
  | zero =>
    intro idx hK hLoop
    unfold vc_has_contradiction_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_has_contradiction_loop.body at hBody
    obtain ⟨len, hLen, hBody⟩ := rustm_bind_eq_ok hBody
    have hLenVal := slice_len_val facts len hLen
    have hNotLt : ¬ (idx < len) := by
      rw [UScalar.lt_equiv]; omega
    simp only [hNotLt, ↓reduceIte] at hBody
    have hCf := (ok_val_inj hBody).symm; subst hCf
    exact absurd (ok_val_inj hCont) (by decide)
  | succ k ih =>
    intro idx hK hLoop
    unfold vc_has_contradiction_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_has_contradiction_loop.body at hBody
    obtain ⟨len, hLen, hBody⟩ := rustm_bind_eq_ok hBody
    have hLenVal := slice_len_val facts len hLen
    have hLt : idx < len := by rw [UScalar.lt_equiv]; omega
    simp only [hLt, ↓reduceIte] at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      cases hF : facts.val[idx.val]'hIn with
      | Bounds var lo hi =>
        rw [hF] at hBody hHold
        dsimp only at hBody
        obtain ⟨b1, hC1, hBody⟩ := rustm_bind_eq_ok hBody
        cases b1 with
        | true =>
          exact interval_is_contradictory_sound lo hi hC1 ⟨env var.val, hHold⟩
        | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨o, hB, hBody⟩ := rustm_bind_eq_ok hBody
          cases o with
          | none =>
            dsimp only at hBody
            obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
            have hCf := (ok_val_inj hBody).symm; subst hCf
            have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
            exact ih idx1 (by omega) hCont
          | some p =>
            rcases p with ⟨vlo, vhi⟩
            dsimp only at hBody
            obtain ⟨b2, hC2, hBody⟩ := rustm_bind_eq_ok hBody
            cases b2 with
            | true =>
              exact interval_is_contradictory_sound vlo vhi hC2
                ⟨env var.val, vc_var_bounds_sound env facts var vlo vhi hFacts hB⟩
            | false =>
              simp only [Bool.false_eq_true, ↓reduceIte] at hBody
              obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
              have hCf := (ok_val_inj hBody).symm; subst hCf
              have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
              exact ih idx1 (by omega) hCont
      | NeConst var val =>
        rw [hF] at hBody hHold
        dsimp only at hBody
        obtain ⟨o, hC, hBody⟩ := rustm_bind_eq_ok hBody
        cases o with
        | none =>
          dsimp only at hBody
          obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
          have hCf := (ok_val_inj hBody).symm; subst hCf
          have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
          exact ih idx1 (by omega) hCont
        | some c =>
          dsimp only at hBody
          by_cases hEq : c = val
          · subst hEq
            have hE := vc_var_const_sound env facts var c hFacts hC
            exact hHold hE
          · simp only [hEq, ↓reduceIte] at hBody
            obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
            have hCf := (ok_val_inj hBody).symm; subst hCf
            have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
            exact ih idx1 (by omega) hCont
      | LtVar lhs rhs =>
        rw [hF] at hBody hHold
        dsimp only at hBody
        have hLtH : env lhs.val < env rhs.val := hHold
        by_cases hEq : lhs = rhs
        · subst hEq; omega
        · simp only [hEq, ↓reduceIte] at hBody
          obtain ⟨o1, hLo, hBody⟩ := rustm_bind_eq_ok hBody
          obtain ⟨o2, hHi, hBody⟩ := rustm_bind_eq_ok hBody
          cases o1 with
          | none =>
            cases o2 <;> (
              dsimp only at hBody
              obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
              have hCf := (ok_val_inj hBody).symm; subst hCf
              have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
              exact ih idx1 (by omega) hCont)
          | some l_lo =>
            cases o2 with
            | none =>
              dsimp only at hBody
              obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
              have hCf := (ok_val_inj hBody).symm; subst hCf
              have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
              exact ih idx1 (by omega) hCont
            | some r_hi =>
              dsimp only at hBody
              by_cases hGeLR : l_lo >= r_hi
              · have h1 := vc_var_lo_sound env facts lhs l_lo hFacts hLo
                have h2 := vc_var_hi_sound env facts rhs r_hi hFacts hHi
                have hLe : r_hi ≤ l_lo := hGeLR
                rw [IScalar.le_equiv] at hLe
                omega
              · simp only [hGeLR, ↓reduceIte] at hBody
                obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
                have hCf := (ok_val_inj hBody).symm; subst hCf
                have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
                exact ih idx1 (by omega) hCont
      | LeVar lhs rhs =>
        rw [hF] at hBody hHold
        dsimp only at hBody
        have hLeH : env lhs.val ≤ env rhs.val := hHold
        obtain ⟨o1, hLo, hBody⟩ := rustm_bind_eq_ok hBody
        obtain ⟨o2, hHi, hBody⟩ := rustm_bind_eq_ok hBody
        cases o1 with
        | none =>
          cases o2 <;> (
            dsimp only at hBody
            obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
            have hCf := (ok_val_inj hBody).symm; subst hCf
            have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
            exact ih idx1 (by omega) hCont)
        | some l_lo =>
          cases o2 with
          | none =>
            dsimp only at hBody
            obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
            have hCf := (ok_val_inj hBody).symm; subst hCf
            have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
            exact ih idx1 (by omega) hCont
          | some r_hi =>
            dsimp only at hBody
            by_cases hGtLR : l_lo > r_hi
            · have h1 := vc_var_lo_sound env facts lhs l_lo hFacts hLo
              have h2 := vc_var_hi_sound env facts rhs r_hi hFacts hHi
              have hLtI : r_hi < l_lo := hGtLR
              rw [IScalar.lt_equiv] at hLtI
              omega
            · simp only [hGtLR, ↓reduceIte] at hBody
              obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
              have hCf := (ok_val_inj hBody).symm; subst hCf
              have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
              exact ih idx1 (by omega) hCont
      | EqVar lhs rhs =>
        rw [hF] at hBody hHold
        dsimp only at hBody
        have hEqH : env lhs.val = env rhs.val := hHold
        obtain ⟨o1, hLo1, hBody⟩ := rustm_bind_eq_ok hBody
        obtain ⟨o2, hHi1, hBody⟩ := rustm_bind_eq_ok hBody
        have hCont2 : ∀ (hRest : (do
            let o3 ← vc_var_lo facts rhs
            let o4 ← vc_var_hi facts lhs
            match o3 with
            | none => do
              let idx1 ← core.num.Usize.saturating_add idx 1#usize
              ok (ControlFlow.cont idx1)
            | some r_lo =>
              match o4 with
              | none => do
                let idx1 ← core.num.Usize.saturating_add idx 1#usize
                ok (ControlFlow.cont idx1)
              | some l_hi =>
                if r_lo > l_hi then ok (ControlFlow.done true)
                else do
                  let idx1 ← core.num.Usize.saturating_add idx 1#usize
                  ok (ControlFlow.cont idx1)) = ok cf), False := by
          intro hRest
          obtain ⟨o3, hLo2, hRest⟩ := rustm_bind_eq_ok hRest
          obtain ⟨o4, hHi2, hRest⟩ := rustm_bind_eq_ok hRest
          cases o3 with
          | none =>
            dsimp only at hRest
            obtain ⟨idx1, hAdd, hRest⟩ := rustm_bind_eq_ok hRest
            have hCf := (ok_val_inj hRest).symm; subst hCf
            have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
            exact ih idx1 (by omega) hCont
          | some r_lo =>
            cases o4 with
            | none =>
              dsimp only at hRest
              obtain ⟨idx1, hAdd, hRest⟩ := rustm_bind_eq_ok hRest
              have hCf := (ok_val_inj hRest).symm; subst hCf
              have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
              exact ih idx1 (by omega) hCont
            | some l_hi =>
              dsimp only at hRest
              by_cases hGtRL : r_lo > l_hi
              · have h1 := vc_var_lo_sound env facts rhs r_lo hFacts hLo2
                have h2 := vc_var_hi_sound env facts lhs l_hi hFacts hHi2
                have hLtI : l_hi < r_lo := hGtRL
                rw [IScalar.lt_equiv] at hLtI
                omega
              · simp only [hGtRL, ↓reduceIte] at hRest
                obtain ⟨idx1, hAdd, hRest⟩ := rustm_bind_eq_ok hRest
                have hCf := (ok_val_inj hRest).symm; subst hCf
                have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
                exact ih idx1 (by omega) hCont
        cases o1 with
        | none =>
          dsimp only at hBody
          exact hCont2 hBody
        | some l_lo =>
          cases o2 with
          | none =>
            dsimp only at hBody
            exact hCont2 hBody
          | some r_hi =>
            dsimp only at hBody
            by_cases hGtLR : l_lo > r_hi
            · have h1 := vc_var_lo_sound env facts lhs l_lo hFacts hLo1
              have h2 := vc_var_hi_sound env facts rhs r_hi hFacts hHi1
              have hLtI : r_hi < l_lo := hGtLR
              rw [IScalar.lt_equiv] at hLtI
              omega
            · simp only [hGtLR, ↓reduceIte] at hBody
              exact hCont2 hBody
      | DiffLe lhs rhs offset =>
        rw [hF] at hBody hHold
        dsimp only at hBody
        have hDiffH : env lhs.val - env rhs.val ≤ offset.val := hHold
        by_cases hBad : ((lhs = rhs) && (offset < 0#i128)) = true
        · rw [Bool.and_eq_true] at hBad
          have hEqLR : lhs = rhs := of_decide_eq_true hBad.1
          have hNeg : offset < 0#i128 := of_decide_eq_true hBad.2
          rw [IScalar.lt_equiv] at hNeg
          have h0 : (0#i128 : Std.I128).val = 0 := by decide
          subst hEqLR
          omega
        · simp only [hBad, Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
          have hCf := (ok_val_inj hBody).symm; subst hCf
          have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
          exact ih idx1 (by omega) hCont
    · omega

private theorem vc_has_contradiction_sound (env : VcEnv) (facts : Slice VcFact)
    (hFacts : FactsHold env facts.val)
    (hContra : vc_has_contradiction facts = ok true) :
    False :=
  vc_has_contradiction_loop_sound env facts hFacts
    (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hContra

/-! ## Section 3: Relational Entailment and `vc_fact_holds_from_sound` -/

private theorem vc_lt_scan_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (lhs rhs : Std.Usize) (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize),
      facts.val.length - idx.val = k →
      vc_lt_scan_loop idx facts lhs rhs = ok true →
      env lhs.val < env rhs.val := by
  intro k
  induction k with
  | zero =>
    intro idx hK hLoop
    unfold vc_lt_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_lt_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      exact absurd (ok_val_inj hCont) (by decide)
  | succ k ih =>
    intro idx hK hLoop
    unfold vc_lt_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_lt_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      cases hF : facts.val[idx.val]'hIn with
      | Bounds _ _ _ | NeConst _ _ | LtVar _ _ | LeVar _ _ =>
        rw [hF] at hBody; dsimp only at hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        exact ih idx1 (by omega) hCont
      | DiffLe l r offset =>
        rw [hF] at hBody hHold; dsimp only at hBody
        have hDiffH : env l.val - env r.val ≤ offset.val := hHold
        by_cases hHit : (((l = lhs) && (r = rhs)) && (offset < 0#i128)) = true
        · rw [Bool.and_eq_true, Bool.and_eq_true] at hHit
          have hL : l = lhs := of_decide_eq_true hHit.1.1
          have hR : r = rhs := of_decide_eq_true hHit.1.2
          have hNeg : offset < 0#i128 := of_decide_eq_true hHit.2
          rw [IScalar.lt_equiv] at hNeg
          have h0 : (0#i128 : Std.I128).val = 0 := by decide
          subst hL; subst hR; omega
        · simp only [hHit, Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
          have hCf := (ok_val_inj hBody).symm; subst hCf
          have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
          exact ih idx1 (by omega) hCont
      | EqVar a b =>
        rw [hF] at hBody hHold; dsimp only at hBody
        have hEqH : env a.val = env b.val := hHold
        obtain ⟨b1, hC1, hBody⟩ := rustm_bind_eq_ok hBody
        by_cases h1 : ((a = lhs) && b1) = true
        · rw [Bool.and_eq_true] at h1
          have hA : a = lhs := of_decide_eq_true h1.1
          rw [h1.2] at hC1
          have hLt := vc_contains_fact_sound env facts (.LtVar b rhs) hFacts hC1
          subst hA; dsimp only [FactHolds] at hLt; omega
        · simp only [h1, Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨b2, hC2, hBody⟩ := rustm_bind_eq_ok hBody
          by_cases h2 : ((b = lhs) && b2) = true
          · rw [Bool.and_eq_true] at h2
            have hB : b = lhs := of_decide_eq_true h2.1
            rw [h2.2] at hC2
            have hLt := vc_contains_fact_sound env facts (.LtVar a rhs) hFacts hC2
            subst hB; dsimp only [FactHolds] at hLt; omega
          · simp only [h2, Bool.false_eq_true, ↓reduceIte] at hBody
            obtain ⟨b3, hC3, hBody⟩ := rustm_bind_eq_ok hBody
            by_cases h3 : ((a = rhs) && b3) = true
            · rw [Bool.and_eq_true] at h3
              have hA : a = rhs := of_decide_eq_true h3.1
              rw [h3.2] at hC3
              have hLt := vc_contains_fact_sound env facts (.LtVar lhs b) hFacts hC3
              subst hA; dsimp only [FactHolds] at hLt; omega
            · simp only [h3, Bool.false_eq_true, ↓reduceIte] at hBody
              obtain ⟨b4, hC4, hBody⟩ := rustm_bind_eq_ok hBody
              by_cases h4 : ((b = rhs) && b4) = true
              · rw [Bool.and_eq_true] at h4
                have hB : b = rhs := of_decide_eq_true h4.1
                rw [h4.2] at hC4
                have hLt := vc_contains_fact_sound env facts (.LtVar lhs a) hFacts hC4
                subst hB; dsimp only [FactHolds] at hLt; omega
              · simp only [h4, Bool.false_eq_true, ↓reduceIte] at hBody
                obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
                have hCf := (ok_val_inj hBody).symm; subst hCf
                have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
                exact ih idx1 (by omega) hCont
    · omega

private theorem vc_lt_holds_sound (env : VcEnv) (facts : Slice VcFact)
    (lhs rhs : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hLt : vc_lt_holds facts lhs rhs = ok true) :
    env lhs.val < env rhs.val := by
  unfold vc_lt_holds at hLt
  obtain ⟨b, hHas, hLt⟩ := rustm_bind_eq_ok hLt
  cases b with
  | true =>
    exact vc_contains_fact_sound env facts (.LtVar lhs rhs) hFacts hHas
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hLt
    obtain ⟨o1, hHi, hLt⟩ := rustm_bind_eq_ok hLt
    obtain ⟨o2, hLo, hLt⟩ := rustm_bind_eq_ok hLt
    cases o1 with
    | none =>
      cases o2 <;>
        exact vc_lt_scan_loop_sound env facts lhs rhs hFacts
          (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLt
    | some ha =>
      cases o2 with
      | none =>
        exact vc_lt_scan_loop_sound env facts lhs rhs hFacts
          (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLt
      | some lb =>
        dsimp only at hLt
        by_cases hCmp : ha < lb
        · have h1 := vc_var_hi_sound env facts lhs ha hFacts hHi
          have h2 := vc_var_lo_sound env facts rhs lb hFacts hLo
          rw [IScalar.lt_equiv] at hCmp
          omega
        · simp only [hCmp, ↓reduceIte] at hLt
          exact vc_lt_scan_loop_sound env facts lhs rhs hFacts
            (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLt

private theorem vc_le_scan_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (lhs rhs : Std.Usize) (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize),
      facts.val.length - idx.val = k →
      vc_le_scan_loop idx facts lhs rhs = ok true →
      env lhs.val ≤ env rhs.val := by
  intro k
  induction k with
  | zero =>
    intro idx hK hLoop
    unfold vc_le_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_le_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      exact absurd (ok_val_inj hCont) (by decide)
  | succ k ih =>
    intro idx hK hLoop
    unfold vc_le_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_le_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      cases hF : facts.val[idx.val]'hIn with
      | Bounds _ _ _ | NeConst _ _ | LtVar _ _ | LeVar _ _ | EqVar _ _ =>
        rw [hF] at hBody; dsimp only at hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        exact ih idx1 (by omega) hCont
      | DiffLe l r offset =>
        rw [hF] at hBody hHold; dsimp only at hBody
        have hDiffH : env l.val - env r.val ≤ offset.val := hHold
        by_cases hHit : (((l = lhs) && (r = rhs)) && (offset <= 0#i128)) = true
        · rw [Bool.and_eq_true, Bool.and_eq_true] at hHit
          have hL : l = lhs := of_decide_eq_true hHit.1.1
          have hR : r = rhs := of_decide_eq_true hHit.1.2
          have hLe0 : offset ≤ 0#i128 := of_decide_eq_true hHit.2
          rw [IScalar.le_equiv] at hLe0
          have h0 : (0#i128 : Std.I128).val = 0 := by decide
          subst hL; subst hR; omega
        · simp only [hHit, Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
          have hCf := (ok_val_inj hBody).symm; subst hCf
          have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
          exact ih idx1 (by omega) hCont
    · omega

private theorem vc_le_holds_sound (env : VcEnv) (facts : Slice VcFact)
    (lhs rhs : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hLe : vc_le_holds facts lhs rhs = ok true) :
    env lhs.val ≤ env rhs.val := by
  unfold vc_le_holds at hLe
  by_cases hEq : lhs = rhs
  · subst hEq; exact Int.le_refl _
  · simp only [hEq, ↓reduceIte] at hLe
    obtain ⟨b1, hC1, hLe⟩ := rustm_bind_eq_ok hLe
    cases b1 with
    | true => exact vc_contains_fact_sound env facts (.LeVar lhs rhs) hFacts hC1
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte] at hLe
      obtain ⟨b2, hC2, hLe⟩ := rustm_bind_eq_ok hLe
      cases b2 with
      | true =>
        have hE := vc_contains_fact_sound env facts (.EqVar lhs rhs) hFacts hC2
        dsimp only [FactHolds] at hE; omega
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hLe
        obtain ⟨b3, hC3, hLe⟩ := rustm_bind_eq_ok hLe
        cases b3 with
        | true =>
          have hE := vc_contains_fact_sound env facts (.EqVar rhs lhs) hFacts hC3
          dsimp only [FactHolds] at hE; omega
        | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hLe
          obtain ⟨b4, hLt, hLe⟩ := rustm_bind_eq_ok hLe
          cases b4 with
          | true =>
            have hL := vc_lt_holds_sound env facts lhs rhs hFacts hLt
            omega
          | false =>
            simp only [Bool.false_eq_true, ↓reduceIte] at hLe
            obtain ⟨o1, hHi, hLe⟩ := rustm_bind_eq_ok hLe
            obtain ⟨o2, hLo, hLe⟩ := rustm_bind_eq_ok hLe
            cases o1 with
            | none =>
              cases o2 <;>
                exact vc_le_scan_loop_sound env facts lhs rhs hFacts
                  (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLe
            | some ha =>
              cases o2 with
              | none =>
                exact vc_le_scan_loop_sound env facts lhs rhs hFacts
                  (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLe
              | some lb =>
                dsimp only at hLe
                by_cases hCmp : ha <= lb
                · have h1 := vc_var_hi_sound env facts lhs ha hFacts hHi
                  have h2 := vc_var_lo_sound env facts rhs lb hFacts hLo
                  rw [IScalar.le_equiv] at hCmp
                  omega
                · simp only [hCmp, ↓reduceIte] at hLe
                  exact vc_le_scan_loop_sound env facts lhs rhs hFacts
                    (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLe

private theorem vc_ne_const_scan_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (val : Std.I128) (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize),
      facts.val.length - idx.val = k →
      vc_ne_const_scan_loop idx facts var val = ok true →
      env var.val ≠ val.val := by
  intro k
  induction k with
  | zero =>
    intro idx hK hLoop
    unfold vc_ne_const_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_ne_const_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      exact absurd (ok_val_inj hCont) (by decide)
  | succ k ih =>
    intro idx hK hLoop
    unfold vc_ne_const_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_ne_const_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      cases hF : facts.val[idx.val]'hIn with
      | Bounds _ _ _ | NeConst _ _ | LtVar _ _ | LeVar _ _ | DiffLe _ _ _ =>
        rw [hF] at hBody; dsimp only at hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        exact ih idx1 (by omega) hCont
      | EqVar lhs rhs =>
        rw [hF] at hBody hHold; dsimp only at hBody
        have hEqH : env lhs.val = env rhs.val := hHold
        obtain ⟨b1, hC1, hBody⟩ := rustm_bind_eq_ok hBody
        by_cases h1 : ((lhs = var) && b1) = true
        · rw [Bool.and_eq_true] at h1
          have hL : lhs = var := of_decide_eq_true h1.1
          rw [h1.2] at hC1
          have hNe := vc_contains_fact_sound env facts (.NeConst rhs val) hFacts hC1
          subst hL; dsimp only [FactHolds] at hNe; omega
        · simp only [h1, Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨b2, hC2, hBody⟩ := rustm_bind_eq_ok hBody
          by_cases h2 : ((rhs = var) && b2) = true
          · rw [Bool.and_eq_true] at h2
            have hR : rhs = var := of_decide_eq_true h2.1
            rw [h2.2] at hC2
            have hNe := vc_contains_fact_sound env facts (.NeConst lhs val) hFacts hC2
            subst hR; dsimp only [FactHolds] at hNe; omega
          · simp only [h2, Bool.false_eq_true, ↓reduceIte] at hBody
            obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
            have hCf := (ok_val_inj hBody).symm; subst hCf
            have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
            exact ih idx1 (by omega) hCont
    · omega

private theorem vc_ne_const_holds_sound (env : VcEnv) (facts : Slice VcFact)
    (var : Std.Usize) (val : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hNe : vc_ne_const_holds facts var val = ok true) :
    env var.val ≠ val.val := by
  unfold vc_ne_const_holds at hNe
  obtain ⟨b, hHas, hNe⟩ := rustm_bind_eq_ok hNe
  cases b with
  | true => exact vc_contains_fact_sound env facts (.NeConst var val) hFacts hHas
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hNe
    obtain ⟨o1, hLo, hNe⟩ := rustm_bind_eq_ok hNe
    have hAfterLo : ∀ (hRest : (do
        let o2 ← vc_var_hi facts var
        match o2 with
        | none => vc_ne_const_scan facts var val
        | some hi =>
          if hi < val then ok true else vc_ne_const_scan facts var val) = ok true),
        env var.val ≠ val.val := by
      intro hRest
      obtain ⟨o2, hHi, hRest⟩ := rustm_bind_eq_ok hRest
      cases o2 with
      | none =>
        exact vc_ne_const_scan_loop_sound env facts var val hFacts
          (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hRest
      | some hi =>
        dsimp only at hRest
        by_cases hLt : hi < val
        · have hH := vc_var_hi_sound env facts var hi hFacts hHi
          rw [IScalar.lt_equiv] at hLt; omega
        · simp only [hLt, ↓reduceIte] at hRest
          exact vc_ne_const_scan_loop_sound env facts var val hFacts
            (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hRest
    cases o1 with
    | none => exact hAfterLo hNe
    | some lo =>
      dsimp only at hNe
      by_cases hGt : lo > val
      · have hL := vc_var_lo_sound env facts var lo hFacts hLo
        have hLt : val < lo := hGt
        rw [IScalar.lt_equiv] at hLt; omega
      · simp only [hGt, ↓reduceIte] at hNe
        exact hAfterLo hNe

private theorem vc_diff_le_scan_loop_sound (env : VcEnv) (facts : Slice VcFact)
    (lhs rhs : Std.Usize) (offset : Std.I128) (hFacts : FactsHold env facts.val) :
    ∀ (k : Nat) (idx : Std.Usize),
      facts.val.length - idx.val = k →
      vc_diff_le_scan_loop idx facts lhs rhs offset = ok true →
      env lhs.val - env rhs.val ≤ offset.val := by
  intro k
  induction k with
  | zero =>
    intro idx hK hLoop
    unfold vc_diff_le_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_diff_le_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      exact absurd (ok_val_inj hCont) (by decide)
  | succ k ih =>
    intro idx hK hLoop
    unfold vc_diff_le_scan_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_diff_le_scan_loop.body at hBody
    rcases slice_get_cases facts idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      have hIdxLtMax : idx.val < Usize.max := by
        have hLenLe := facts.property; omega
      have hHold := hFacts _ (List.getElem_mem hIn)
      cases hF : facts.val[idx.val]'hIn with
      | Bounds _ _ _ | NeConst _ _ | LtVar _ _ | LeVar _ _ | EqVar _ _ =>
        rw [hF] at hBody; dsimp only at hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        exact ih idx1 (by omega) hCont
      | DiffLe l r o =>
        rw [hF] at hBody hHold; dsimp only at hBody
        have hDiffH : env l.val - env r.val ≤ o.val := hHold
        by_cases hHit : (((l = lhs) && (r = rhs)) && (o <= offset)) = true
        · rw [Bool.and_eq_true, Bool.and_eq_true] at hHit
          have hL : l = lhs := of_decide_eq_true hHit.1.1
          have hR : r = rhs := of_decide_eq_true hHit.1.2
          have hLeO : o ≤ offset := of_decide_eq_true hHit.2
          rw [IScalar.le_equiv] at hLeO
          subst hL; subst hR; omega
        · simp only [hHit, Bool.false_eq_true, ↓reduceIte] at hBody
          obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
          have hCf := (ok_val_inj hBody).symm; subst hCf
          have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
          exact ih idx1 (by omega) hCont
    · omega

/-- **Theorem 1 (`vc_fact_holds_from_sound`)**:
    Whenever `FactsHold env facts.val` and `vc_fact_holds_from facts goal = ok true`,
    `FactHolds env goal` holds mathematically in `VcEnv`. -/
theorem vc_fact_holds_from_sound (env : VcEnv) (facts : Slice VcFact) (goal : VcFact)
    (hFacts : FactsHold env facts.val)
    (hHolds : vc_fact_holds_from facts goal = ok true) :
    FactHolds env goal := by
  unfold vc_fact_holds_from at hHolds
  obtain ⟨bContra, hContra, hHolds⟩ := rustm_bind_eq_ok hHolds
  cases bContra with
  | true => exact False.elim (vc_has_contradiction_sound env facts hFacts hContra)
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hHolds
    obtain ⟨bHas, hHas, hHolds⟩ := rustm_bind_eq_ok hHolds
    cases bHas with
    | true => exact vc_contains_fact_sound env facts goal hFacts hHas
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte] at hHolds
      cases goal with
      | Bounds var lo hi =>
        dsimp only at hHolds
        obtain ⟨o1, hLo, hHolds⟩ := rustm_bind_eq_ok hHolds
        obtain ⟨o2, hHi, hHolds⟩ := rustm_bind_eq_ok hHolds
        cases o1 with
        | none => cases o2 <;> exact absurd (ok_val_inj hHolds) (by decide)
        | some l =>
          cases o2 with
          | none => exact absurd (ok_val_inj hHolds) (by decide)
          | some h =>
            have hBool := ok_val_inj hHolds
            rw [Bool.and_eq_true] at hBool
            have h1 : lo ≤ l := of_decide_eq_true hBool.1
            have h2 : h ≤ hi := of_decide_eq_true hBool.2
            rw [IScalar.le_equiv] at h1 h2
            have hL := vc_var_lo_sound env facts var l hFacts hLo
            have hH := vc_var_hi_sound env facts var h hFacts hHi
            exact ⟨by omega, by omega⟩
      | NeConst var val =>
        exact vc_ne_const_holds_sound env facts var val hFacts hHolds
      | LtVar lhs rhs =>
        exact vc_lt_holds_sound env facts lhs rhs hFacts hHolds
      | LeVar lhs rhs =>
        exact vc_le_holds_sound env facts lhs rhs hFacts hHolds
      | EqVar lhs rhs =>
        dsimp only at hHolds
        by_cases hEq : lhs = rhs
        · subst hEq; rfl
        · simp only [hEq, ↓reduceIte] at hHolds
          obtain ⟨bSym, hSym, hHolds⟩ := rustm_bind_eq_ok hHolds
          cases bSym with
          | true =>
            have hE := vc_contains_fact_sound env facts (.EqVar rhs lhs) hFacts hSym
            dsimp only [FactHolds] at hE; exact hE.symm
          | false =>
            simp only [Bool.false_eq_true, ↓reduceIte] at hHolds
            obtain ⟨o1, hC1, hHolds⟩ := rustm_bind_eq_ok hHolds
            obtain ⟨o2, hC2, hHolds⟩ := rustm_bind_eq_ok hHolds
            cases o1 with
            | none => cases o2 <;> exact absurd (ok_val_inj hHolds) (by decide)
            | some ca =>
              cases o2 with
              | none => exact absurd (ok_val_inj hHolds) (by decide)
              | some cb =>
                have hEqC : ca = cb := of_decide_eq_true (ok_val_inj hHolds)
                subst hEqC
                have h1 := vc_var_const_sound env facts lhs ca hFacts hC1
                have h2 := vc_var_const_sound env facts rhs ca hFacts hC2
                dsimp only [FactHolds]; omega
      | DiffLe lhs rhs offset =>
        dsimp only at hHolds
        have h0 : (0#i128 : Std.I128).val = 0 := by decide
        have hNeg1 : ((-1)#i128 : Std.I128).val = -1 := by decide
        by_cases hRefl : ((lhs = rhs) && (offset >= 0#i128)) = true
        · rw [Bool.and_eq_true] at hRefl
          have hE : lhs = rhs := of_decide_eq_true hRefl.1
          have hGe : 0#i128 ≤ offset := of_decide_eq_true hRefl.2
          rw [IScalar.le_equiv] at hGe
          subst hE; dsimp only [FactHolds]; omega
        · simp only [hRefl, Bool.false_eq_true, ↓reduceIte] at hHolds
          obtain ⟨bLe, hLe, hHolds⟩ := rustm_bind_eq_ok hHolds
          by_cases hCLe : ((offset >= 0#i128) && bLe) = true
          · rw [Bool.and_eq_true] at hCLe
            have hGe : 0#i128 ≤ offset := of_decide_eq_true hCLe.1
            rw [IScalar.le_equiv] at hGe
            rw [hCLe.2] at hLe
            have hL := vc_le_holds_sound env facts lhs rhs hFacts hLe
            dsimp only [FactHolds]; omega
          · simp only [hCLe, Bool.false_eq_true, ↓reduceIte] at hHolds
            obtain ⟨bLt, hLt, hHolds⟩ := rustm_bind_eq_ok hHolds
            by_cases hCLt : ((offset >= (-1)#i128) && bLt) = true
            · rw [Bool.and_eq_true] at hCLt
              have hGe : (-1)#i128 ≤ offset := of_decide_eq_true hCLt.1
              rw [IScalar.le_equiv] at hGe
              rw [hCLt.2] at hLt
              have hL := vc_lt_holds_sound env facts lhs rhs hFacts hLt
              dsimp only [FactHolds]; omega
            · simp only [hCLt, Bool.false_eq_true, ↓reduceIte] at hHolds
              obtain ⟨o1, hHi, hHolds⟩ := rustm_bind_eq_ok hHolds
              obtain ⟨o2, hLo, hHolds⟩ := rustm_bind_eq_ok hHolds
              cases o1 with
              | none =>
                cases o2 <;>
                  exact vc_diff_le_scan_loop_sound env facts lhs rhs offset hFacts
                    (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hHolds
              | some ha =>
                cases o2 with
                | none =>
                  exact vc_diff_le_scan_loop_sound env facts lhs rhs offset hFacts
                    (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hHolds
                | some lb =>
                  dsimp only at hHolds
                  obtain ⟨oD, hSub, hHolds⟩ := rustm_bind_eq_ok hHolds
                  cases oD with
                  | none =>
                    exact vc_diff_le_scan_loop_sound env facts lhs rhs offset hFacts
                      (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hHolds
                  | some diff =>
                    dsimp only at hHolds
                    by_cases hLeD : diff <= offset
                    · have h1 := vc_var_hi_sound env facts lhs ha hFacts hHi
                      have h2 := vc_var_lo_sound env facts rhs lb hFacts hLo
                      have h3 := interval_sub_hi_sound ha lb diff (env lhs.val) (env rhs.val) h1 h2 hSub
                      rw [IScalar.le_equiv] at hLeD
                      dsimp only [FactHolds]; omega
                    · simp only [hLeD, ↓reduceIte] at hHolds
                      exact vc_diff_le_scan_loop_sound env facts lhs rhs offset hFacts
                        (facts.val.length - (0#usize : Std.Usize).val) 0#usize rfl hHolds

/-! ## Section 4: Arithmetic, Division, Bounds, and Negation Safety Soundness -/

private theorem mul_in_four_corners (la ha lb hb a b : Int)
    (hA1 : la ≤ a) (hA2 : a ≤ ha) (hB1 : lb ≤ b) (hB2 : b ≤ hb) :
    min (min (la * lb) (la * hb)) (min (ha * lb) (ha * hb)) ≤ a * b ∧
    a * b ≤ max (max (la * lb) (la * hb)) (max (ha * lb) (ha * hb)) := by
  have hLinearB : ∀ x : Int, min (x * lb) (x * hb) ≤ x * b ∧ x * b ≤ max (x * lb) (x * hb) := by
    intro x
    by_cases hX : 0 ≤ x
    · have h1 : x * lb ≤ x * b := Int.mul_le_mul_of_nonneg_left hB1 hX
      have h2 : x * b ≤ x * hb := Int.mul_le_mul_of_nonneg_left hB2 hX
      omega
    · have hX' : x ≤ 0 := by omega
      have h1 : x * hb ≤ x * b := Int.mul_le_mul_of_nonpos_left hX' hB2
      have h2 : x * b ≤ x * lb := Int.mul_le_mul_of_nonpos_left hX' hB1
      omega
  have hLinearA : ∀ y : Int, min (la * y) (ha * y) ≤ a * y ∧ a * y ≤ max (la * y) (ha * y) := by
    intro y
    by_cases hY : 0 ≤ y
    · have h1 : la * y ≤ a * y := Int.mul_le_mul_of_nonneg_right hA1 hY
      have h2 : a * y ≤ ha * y := Int.mul_le_mul_of_nonneg_right hA2 hY
      omega
    · have hY' : y ≤ 0 := by omega
      have h1 : ha * y ≤ a * y := Int.mul_le_mul_of_nonpos_right hA2 hY'
      have h2 : a * y ≤ la * y := Int.mul_le_mul_of_nonpos_right hA1 hY'
      omega
  have ⟨h1, h2⟩ := hLinearB a
  have ⟨h3, h4⟩ := hLinearA lb
  have ⟨h5, h6⟩ := hLinearA hb
  omega

private theorem interval_mul_bounds_sound (la ha lb hb lo hi : Std.I128) (a b : Int)
    (hA1 : la.val ≤ a) (hA2 : a ≤ ha.val) (hB1 : lb.val ≤ b) (hB2 : b ≤ hb.val)
    (hMul : interval_mul_bounds la ha lb hb = ok (some (lo, hi))) :
    lo.val ≤ a * b ∧ a * b ≤ hi.val := by
  unfold interval_mul_bounds at hMul
  obtain ⟨o1, h1, hMul⟩ := rustm_bind_eq_ok hMul
  obtain ⟨o2, h2, hMul⟩ := rustm_bind_eq_ok hMul
  obtain ⟨o3, h3, hMul⟩ := rustm_bind_eq_ok hMul
  obtain ⟨o4, h4, hMul⟩ := rustm_bind_eq_ok hMul
  cases o1 with
  | none => cases ok_val_inj hMul
  | some p1 =>
    cases o2 with
    | none => cases ok_val_inj hMul
    | some p2 =>
      cases o3 with
      | none => cases ok_val_inj hMul
      | some p3 =>
        cases o4 with
        | none => cases ok_val_inj hMul
        | some p4 =>
          dsimp only at hMul
          obtain ⟨m12, hm12, hMul⟩ := rustm_bind_eq_ok hMul
          obtain ⟨m34, hm34, hMul⟩ := rustm_bind_eq_ok hMul
          obtain ⟨lo', hlo', hMul⟩ := rustm_bind_eq_ok hMul
          obtain ⟨M12, hM12, hMul⟩ := rustm_bind_eq_ok hMul
          obtain ⟨M34, hM34, hMul⟩ := rustm_bind_eq_ok hMul
          obtain ⟨hi', hhi', hMul⟩ := rustm_bind_eq_ok hMul
          have hEq := Option.some.inj (ok_val_inj hMul)
          have hLoEq := (Prod.mk.inj hEq).1; have hHiEq := (Prod.mk.inj hEq).2
          subst hLoEq; subst hHiEq
          have hp1 := i128_checked_mul_some h1
          have hp2 := i128_checked_mul_some h2
          have hp3 := i128_checked_mul_some h3
          have hp4 := i128_checked_mul_some h4
          have hm12' := (min_i128_spec p1 p2 m12 hm12).2
          have hm34' := (min_i128_spec p3 p4 m34 hm34).2
          have hlo'' := (min_i128_spec m12 m34 lo' hlo').2
          have hM12' := (max_i128_spec p1 p2 M12 hM12).2
          have hM34' := (max_i128_spec p3 p4 M34 hM34).2
          have hhi'' := (max_i128_spec M12 M34 hi' hhi').2
          have ⟨hC1, hC2⟩ := mul_in_four_corners la.val ha.val lb.val hb.val a b hA1 hA2 hB1 hB2
          omega

private theorem verify_int_range_shape (kind : VerifyIntKind) :
    ((VerifyIntRange kind).1 = 0 ∧ 0 < (VerifyIntRange kind).2) ∨
    ((VerifyIntRange kind).1 = -(VerifyIntRange kind).2 - 1 ∧ 0 < (VerifyIntRange kind).2) := by
  cases kind <;> simp [VerifyIntRange]

private theorem tdiv_in_range_of_div_safe (kind : VerifyIntKind) (a b : Int)
    (hA : (VerifyIntRange kind).1 ≤ a ∧ a ≤ (VerifyIntRange kind).2)
    (hB : (VerifyIntRange kind).1 ≤ b ∧ b ≤ (VerifyIntRange kind).2)
    (hNe0 : b ≠ 0)
    (hNoMin : (VerifyIntRange kind).1 < 0 → ¬ (a = (VerifyIntRange kind).1 ∧ b = -1)) :
    (VerifyIntRange kind).1 ≤ Int.tdiv a b ∧ Int.tdiv a b ≤ (VerifyIntRange kind).2 := by
  rcases verify_int_range_shape kind with ⟨hLo0, hHiPos⟩ | ⟨hLoNeg, hHiPos⟩
  · -- Unsigned: 0 ≤ a ≤ hi, 1 ≤ b
    have hA0 : 0 ≤ a := by omega
    have hBPos : 0 < b := by omega
    have hNonneg : 0 ≤ Int.tdiv a b := Int.tdiv_nonneg hA0 (by omega)
    have hNat : (Int.tdiv a b).natAbs ≤ a.natAbs := by
      rw [Int.natAbs_tdiv]; exact Nat.div_le_self _ _
    omega
  · -- Signed: lo = -hi - 1, hi > 0
    have hNoMin' : ¬ (a = (VerifyIntRange kind).1 ∧ b = -1) := hNoMin (by omega)
    by_cases hB1 : b = 1
    · subst hB1; rw [Int.tdiv_one]; exact hA
    · by_cases hBNeg1 : b = -1
      · subst hBNeg1
        have hANe : a ≠ (VerifyIntRange kind).1 := fun h => hNoMin' ⟨h, rfl⟩
        rw [Int.tdiv_neg, Int.tdiv_one]
        omega
      · have hAbsB : 2 ≤ b.natAbs := by omega
        have hAbsA : a.natAbs ≤ (VerifyIntRange kind).2.natAbs + 1 := by omega
        have hDivAbs : (Int.tdiv a b).natAbs ≤ (VerifyIntRange kind).2.natAbs := by
          rw [Int.natAbs_tdiv]
          change a.natAbs / b.natAbs ≤ (VerifyIntRange kind).2.natAbs
          have h1 : a.natAbs / b.natAbs ≤ ((VerifyIntRange kind).2.natAbs + 1) / 2 :=
            Nat.le_trans (Nat.div_le_div_right hAbsA) (Nat.div_le_div_left hAbsB (by omega))
          have hHiNat : 1 ≤ (VerifyIntRange kind).2.natAbs := by omega
          omega
        omega

private theorem tmod_nonpos_of_nonpos_aux (a b : Int) (hA : a ≤ 0) :
    Int.tmod a b ≤ 0 := by
  have hNeg : 0 ≤ -a := by omega
  have hNonneg : 0 ≤ Int.tmod (-a) b := Int.tmod_nonneg b hNeg
  rw [Int.neg_tmod] at hNonneg
  omega

private theorem tmod_in_range_of_div_safe (kind : VerifyIntKind) (a b : Int)
    (hA : (VerifyIntRange kind).1 ≤ a ∧ a ≤ (VerifyIntRange kind).2) :
    (VerifyIntRange kind).1 ≤ Int.tmod a b ∧ Int.tmod a b ≤ (VerifyIntRange kind).2 := by
  have hAbsLe : (Int.tmod a b).natAbs ≤ a.natAbs := by
    rw [Int.natAbs_tmod]; exact Nat.mod_le _ _
  rcases verify_int_range_shape kind with ⟨hLo0, hHiPos⟩ | ⟨hLoNeg, hHiPos⟩
  · have hA0 : 0 ≤ a := by omega
    have hModNonneg : 0 ≤ Int.tmod a b := Int.tmod_nonneg b hA0
    omega
  · by_cases hA0 : 0 ≤ a
    · have hModNonneg : 0 ≤ Int.tmod a b := Int.tmod_nonneg b hA0
      omega
    · have hModNonpos : Int.tmod a b ≤ 0 := tmod_nonpos_of_nonpos_aux a b (by omega)
      omega

/-- **Theorem 2 (`vc_check_div_safe_sound`)**:
    Whenever `FactsHold env facts.val` and `vc_check_div_safe facts kind lhs rhs = ok true`,
    division/remainder is safe (`env rhs ≠ 0` and for signed kinds `¬(env lhs = MIN ∧ env rhs = -1)`). -/
theorem vc_check_div_safe_sound (env : VcEnv) (facts : Slice VcFact)
    (kind : VerifyIntKind) (lhs rhs : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hSafe : vc_check_div_safe facts kind lhs rhs = ok true) :
    DivSafe env kind lhs rhs := by
  unfold vc_check_div_safe at hSafe
  obtain ⟨bContra, hContra, hSafe⟩ := rustm_bind_eq_ok hSafe
  cases bContra with
  | true => exact False.elim (vc_has_contradiction_sound env facts hFacts hContra)
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hSafe
    obtain ⟨bNe0, hNe0, hSafe⟩ := rustm_bind_eq_ok hSafe
    cases bNe0 with
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte] at hSafe
      exact absurd (ok_val_inj hSafe) (by decide)
    | true =>
      simp only [↓reduceIte] at hSafe
      have hRhsNe0 : env rhs.val ≠ 0 := by
        have h0 : (0#i128 : Std.I128).val = 0 := by decide
        have := vc_ne_const_holds_sound env facts rhs 0#i128 hFacts hNe0
        omega
      obtain ⟨⟨min_v, max_v⟩, hRange, hSafe⟩ := rustm_bind_eq_ok hSafe
      have ⟨_, hExact⟩ := int_prim_range_exact kind min_v max_v hRange
      have hMinEq : min_v.val = (VerifyIntRange kind).1 := congrArg Prod.fst hExact
      refine ⟨hRhsNe0, fun hSigned ⟨hLMin, hRNeg1⟩ => ?_⟩
      have h0 : (0#i128 : Std.I128).val = 0 := by decide
      have hNeg1 : ((-1)#i128 : Std.I128).val = -1 := by decide
      have hMinLt0 : min_v < 0#i128 := by rw [IScalar.lt_equiv]; omega
      change (if min_v < 0#i128 then _ else _) = ok true at hSafe
      simp only [hMinLt0, ↓reduceIte] at hSafe
      obtain ⟨oLo, hLo, hSafe⟩ := rustm_bind_eq_ok hSafe
      obtain ⟨bAbove, hAbove, hSafe⟩ := rustm_bind_eq_ok hSafe
      cases bAbove with
      | true =>
        cases oLo with
        | none => exact absurd (ok_val_inj hAbove) (by decide)
        | some l =>
          have hGt : l > min_v := of_decide_eq_true (ok_val_inj hAbove)
          have hLt : min_v < l := hGt
          rw [IScalar.lt_equiv] at hLt
          have hL := vc_var_lo_sound env facts lhs l hFacts hLo
          omega
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hSafe
        have hNeNeg1 := vc_ne_const_holds_sound env facts rhs (-1)#i128 hFacts hSafe
        omega

/-- **Theorem 3 (`vc_check_arith_no_overflow_sound`)**:
    Whenever `FactsHold env facts.val` and `vc_check_arith_no_overflow facts op kind lhs rhs = ok true`,
    the mathematical result of `op` fits in `VerifyIntRange kind` (and is division-safe for `Div`/`Rem`). -/
theorem vc_check_arith_no_overflow_sound (env : VcEnv) (facts : Slice VcFact)
    (op : VcArithOp) (kind : VerifyIntKind) (lhs rhs : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hOk : vc_check_arith_no_overflow facts op kind lhs rhs = ok true) :
    ArithInRange env op kind lhs rhs := by
  unfold vc_check_arith_no_overflow at hOk
  obtain ⟨bContra, hContra, hOk⟩ := rustm_bind_eq_ok hOk
  cases bContra with
  | true => exact False.elim (vc_has_contradiction_sound env facts hFacts hContra)
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hOk
    obtain ⟨oA, hBA, hOk⟩ := rustm_bind_eq_ok hOk
    cases oA with
    | none => exact absurd (ok_val_inj hOk) (by decide)
    | some pA =>
      rcases pA with ⟨la, ha⟩
      dsimp only at hOk
      obtain ⟨oB, hBB, hOk⟩ := rustm_bind_eq_ok hOk
      cases oB with
      | none => exact absurd (ok_val_inj hOk) (by decide)
      | some pB =>
        rcases pB with ⟨lb, hb⟩
        have ⟨hA1, hA2⟩ := vc_var_bounds_sound env facts lhs la ha hFacts hBA
        have ⟨hB1, hB2⟩ := vc_var_bounds_sound env facts rhs lb hb hFacts hBB
        cases op with
        | Add =>
          dsimp only at hOk
          obtain ⟨o1, h1, hOk⟩ := rustm_bind_eq_ok hOk
          obtain ⟨o2, h2, hOk⟩ := rustm_bind_eq_ok hOk
          cases o1 with
          | none => cases o2 <;> exact absurd (ok_val_inj hOk) (by decide)
          | some lo =>
            cases o2 with
            | none => exact absurd (ok_val_inj hOk) (by decide)
            | some hi =>
              have hLo := interval_add_lo_sound la lb lo (env lhs.val) (env rhs.val) hA1 hB1 h1
              have hHi := interval_add_hi_sound ha hb hi (env lhs.val) (env rhs.val) hA2 hB2 h2
              have hFit := (interval_fits_prim_sound lo hi kind hOk).2 (env lhs.val + env rhs.val) hLo hHi
              exact ⟨hFit.1, hFit.2, fun h => by cases h <;> contradiction⟩
        | Sub =>
          dsimp only at hOk
          obtain ⟨o1, h1, hOk⟩ := rustm_bind_eq_ok hOk
          obtain ⟨o2, h2, hOk⟩ := rustm_bind_eq_ok hOk
          cases o1 with
          | none => cases o2 <;> exact absurd (ok_val_inj hOk) (by decide)
          | some lo =>
            cases o2 with
            | none => exact absurd (ok_val_inj hOk) (by decide)
            | some hi =>
              have hLo := interval_sub_lo_sound la hb lo (env lhs.val) (env rhs.val) hA1 hB2 h1
              have hHi := interval_sub_hi_sound ha lb hi (env lhs.val) (env rhs.val) hA2 hB1 h2
              have hFit := (interval_fits_prim_sound lo hi kind hOk).2 (env lhs.val - env rhs.val) hLo hHi
              exact ⟨hFit.1, hFit.2, fun h => by cases h <;> contradiction⟩
        | Mul =>
          dsimp only at hOk
          obtain ⟨oM, hM, hOk⟩ := rustm_bind_eq_ok hOk
          cases oM with
          | none => exact absurd (ok_val_inj hOk) (by decide)
          | some pM =>
            rcases pM with ⟨lo, hi⟩
            have ⟨hLo, hHi⟩ := interval_mul_bounds_sound la ha lb hb lo hi
              (env lhs.val) (env rhs.val) hA1 hA2 hB1 hB2 hM
            have hFit := (interval_fits_prim_sound lo hi kind hOk).2 (env lhs.val * env rhs.val) hLo hHi
            exact ⟨hFit.1, hFit.2, fun h => by cases h <;> contradiction⟩
        | Div =>
          dsimp only at hOk
          obtain ⟨b1, hFitA, hOk⟩ := rustm_bind_eq_ok hOk
          cases b1 with
          | false => exact absurd (ok_val_inj hOk) (by decide)
          | true =>
            simp only [↓reduceIte] at hOk
            obtain ⟨b2, hFitB, hOk⟩ := rustm_bind_eq_ok hOk
            cases b2 with
            | false => exact absurd (ok_val_inj hOk) (by decide)
            | true =>
              simp only [↓reduceIte] at hOk
              have hInA := (interval_fits_prim_sound la ha kind hFitA).2 (env lhs.val) hA1 hA2
              have hInB := (interval_fits_prim_sound lb hb kind hFitB).2 (env rhs.val) hB1 hB2
              have hDiv := vc_check_div_safe_sound env facts kind lhs rhs hFacts hOk
              have hRes := tdiv_in_range_of_div_safe kind (env lhs.val) (env rhs.val)
                hInA hInB hDiv.1 hDiv.2
              exact ⟨hRes.1, hRes.2, fun _ => hDiv⟩
        | Rem =>
          dsimp only at hOk
          obtain ⟨b1, hFitA, hOk⟩ := rustm_bind_eq_ok hOk
          cases b1 with
          | false => exact absurd (ok_val_inj hOk) (by decide)
          | true =>
            simp only [↓reduceIte] at hOk
            obtain ⟨b2, hFitB, hOk⟩ := rustm_bind_eq_ok hOk
            cases b2 with
            | false => exact absurd (ok_val_inj hOk) (by decide)
            | true =>
              simp only [↓reduceIte] at hOk
              have hInA := (interval_fits_prim_sound la ha kind hFitA).2 (env lhs.val) hA1 hA2
              have hDiv := vc_check_div_safe_sound env facts kind lhs rhs hFacts hOk
              have hRes := tmod_in_range_of_div_safe kind (env lhs.val) (env rhs.val) hInA
              exact ⟨hRes.1, hRes.2, fun _ => hDiv⟩

/-- **Theorem 4 (`vc_check_bounds_safe_sound`)**:
    Whenever `FactsHold env facts.val` and `vc_check_bounds_safe facts len_var idx_var = ok true`,
    `0 ≤ env idx_var.val ∧ env idx_var.val < env len_var.val`. -/
theorem vc_check_bounds_safe_sound (env : VcEnv) (facts : Slice VcFact)
    (len_var idx_var : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hSafe : vc_check_bounds_safe facts len_var idx_var = ok true) :
    0 ≤ env idx_var.val ∧ env idx_var.val < env len_var.val := by
  unfold vc_check_bounds_safe at hSafe
  obtain ⟨bContra, hContra, hSafe⟩ := rustm_bind_eq_ok hSafe
  cases bContra with
  | true => exact False.elim (vc_has_contradiction_sound env facts hFacts hContra)
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hSafe
    obtain ⟨oLo, hLo, hSafe⟩ := rustm_bind_eq_ok hSafe
    cases oLo with
    | none =>
      dsimp only at hSafe
      rw [bind_ok] at hSafe
      simp only [Bool.false_eq_true, ↓reduceIte] at hSafe
      exact absurd (ok_val_inj hSafe) (by decide)
    | some l =>
      dsimp only at hSafe
      obtain ⟨bNonneg, hNonneg, hSafe⟩ := rustm_bind_eq_ok hSafe
      cases bNonneg with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hSafe
        exact absurd (ok_val_inj hSafe) (by decide)
      | true =>
        simp only [↓reduceIte] at hSafe
        have hGe0 : 0#i128 ≤ l := of_decide_eq_true (ok_val_inj hNonneg)
        rw [IScalar.le_equiv] at hGe0
        have h0 : (0#i128 : Std.I128).val = 0 := by decide
        have hL := vc_var_lo_sound env facts idx_var l hFacts hLo
        have hLt := vc_lt_holds_sound env facts idx_var len_var hFacts hSafe
        exact ⟨by omega, hLt⟩

/-- **Theorem 5 (`vc_check_neg_no_overflow_sound`)**:
    Whenever `FactsHold env facts.val` and `vc_check_neg_no_overflow facts kind src = ok true`,
    `-(env src.val)` lies inside `VerifyIntRange kind`. -/
theorem vc_check_neg_no_overflow_sound (env : VcEnv) (facts : Slice VcFact)
    (kind : VerifyIntKind) (src : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hOk : vc_check_neg_no_overflow facts kind src = ok true) :
    NegInRange env kind src := by
  unfold vc_check_neg_no_overflow at hOk
  obtain ⟨bContra, hContra, hOk⟩ := rustm_bind_eq_ok hOk
  cases bContra with
  | true => exact False.elim (vc_has_contradiction_sound env facts hFacts hContra)
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte] at hOk
    obtain ⟨oB, hB, hOk⟩ := rustm_bind_eq_ok hOk
    cases oB with
    | none => exact absurd (ok_val_inj hOk) (by decide)
    | some p =>
      rcases p with ⟨lo, hi⟩
      dsimp only at hOk
      obtain ⟨o1, hNegHi, hOk⟩ := rustm_bind_eq_ok hOk
      obtain ⟨o2, hNegLo, hOk⟩ := rustm_bind_eq_ok hOk
      cases o1 with
      | none => cases o2 <;> exact absurd (ok_val_inj hOk) (by decide)
      | some neg_hi =>
        cases o2 with
        | none => exact absurd (ok_val_inj hOk) (by decide)
        | some neg_lo =>
          have ⟨h1, h2⟩ := vc_var_bounds_sound env facts src lo hi hFacts hB
          have hNH := i128_checked_neg_some hNegHi
          have hNL := i128_checked_neg_some hNegLo
          exact (interval_fits_prim_sound neg_hi neg_lo kind hOk).2 (-(env src.val))
            (by omega) (by omega)

/-! ## Section 5: Instruction Stepping and Full-Program Soundness -/

private theorem vc_arith_result_bounds_sound (env : VcEnv) (facts : Slice VcFact)
    (op : VcArithOp) (kind : VerifyIntKind) (lhs rhs : Std.Usize) (lo hi : Std.I128)
    (hFacts : FactsHold env facts.val)
    (hRes : vc_arith_result_bounds facts op kind lhs rhs = ok (some (lo, hi))) :
    lo.val ≤ EvalArith op (env lhs.val) (env rhs.val) ∧
    EvalArith op (env lhs.val) (env rhs.val) ≤ hi.val := by
  unfold vc_arith_result_bounds at hRes
  obtain ⟨oA, hBA, hRes⟩ := rustm_bind_eq_ok hRes
  cases oA with
  | none => cases ok_val_inj hRes
  | some pA =>
    rcases pA with ⟨la, ha⟩
    dsimp only at hRes
    obtain ⟨oB, hBB, hRes⟩ := rustm_bind_eq_ok hRes
    cases oB with
    | none => cases ok_val_inj hRes
    | some pB =>
      rcases pB with ⟨lb, hb⟩
      have ⟨hA1, hA2⟩ := vc_var_bounds_sound env facts lhs la ha hFacts hBA
      have ⟨hB1, hB2⟩ := vc_var_bounds_sound env facts rhs lb hb hFacts hBB
      cases op with
      | Add =>
        dsimp only at hRes
        obtain ⟨o1, h1, hRes⟩ := rustm_bind_eq_ok hRes
        obtain ⟨o2, h2, hRes⟩ := rustm_bind_eq_ok hRes
        cases o1 with
        | none => cases o2 <;> cases ok_val_inj hRes
        | some lo' =>
          cases o2 with
          | none => cases ok_val_inj hRes
          | some hi' =>
            have hEq := Option.some.inj (ok_val_inj hRes)
            have hL := (Prod.mk.inj hEq).1; have hH := (Prod.mk.inj hEq).2
            subst hL; subst hH
            exact ⟨interval_add_lo_sound la lb lo' (env lhs.val) (env rhs.val) hA1 hB1 h1,
                   interval_add_hi_sound ha hb hi' (env lhs.val) (env rhs.val) hA2 hB2 h2⟩
      | Sub =>
        dsimp only at hRes
        obtain ⟨o1, h1, hRes⟩ := rustm_bind_eq_ok hRes
        obtain ⟨o2, h2, hRes⟩ := rustm_bind_eq_ok hRes
        cases o1 with
        | none => cases o2 <;> cases ok_val_inj hRes
        | some lo' =>
          cases o2 with
          | none => cases ok_val_inj hRes
          | some hi' =>
            have hEq := Option.some.inj (ok_val_inj hRes)
            have hL := (Prod.mk.inj hEq).1; have hH := (Prod.mk.inj hEq).2
            subst hL; subst hH
            exact ⟨interval_sub_lo_sound la hb lo' (env lhs.val) (env rhs.val) hA1 hB2 h1,
                   interval_sub_hi_sound ha lb hi' (env lhs.val) (env rhs.val) hA2 hB1 h2⟩
      | Mul =>
        exact interval_mul_bounds_sound la ha lb hb lo hi
          (env lhs.val) (env rhs.val) hA1 hA2 hB1 hB2 hRes
      | Div =>
        dsimp only at hRes
        obtain ⟨b1, hFitA, hRes⟩ := rustm_bind_eq_ok hRes
        cases b1 with
        | false => cases ok_val_inj hRes
        | true =>
          simp only [↓reduceIte] at hRes
          obtain ⟨b2, hFitB, hRes⟩ := rustm_bind_eq_ok hRes
          cases b2 with
          | false => cases ok_val_inj hRes
          | true =>
            simp only [↓reduceIte] at hRes
            obtain ⟨b3, hDiv, hRes⟩ := rustm_bind_eq_ok hRes
            cases b3 with
            | false => cases ok_val_inj hRes
            | true =>
              simp only [↓reduceIte] at hRes
              obtain ⟨⟨lo', hi'⟩, hRange, hRes⟩ := rustm_bind_eq_ok hRes
              have hEq := Option.some.inj (ok_val_inj hRes)
              have hL := (Prod.mk.inj hEq).1; have hH := (Prod.mk.inj hEq).2
              subst hL; subst hH
              have ⟨_, hExact⟩ := int_prim_range_exact kind lo' hi' hRange
              have hLoEq : lo'.val = (VerifyIntRange kind).1 := congrArg Prod.fst hExact
              have hHiEq : hi'.val = (VerifyIntRange kind).2 := congrArg Prod.snd hExact
              have hInA := (interval_fits_prim_sound la ha kind hFitA).2 (env lhs.val) hA1 hA2
              have hInB := (interval_fits_prim_sound lb hb kind hFitB).2 (env rhs.val) hB1 hB2
              have hDivS := vc_check_div_safe_sound env facts kind lhs rhs hFacts hDiv
              have hR := tdiv_in_range_of_div_safe kind (env lhs.val) (env rhs.val)
                hInA hInB hDivS.1 hDivS.2
              dsimp only [EvalArith]; omega
      | Rem =>
        dsimp only at hRes
        obtain ⟨b1, hFitA, hRes⟩ := rustm_bind_eq_ok hRes
        cases b1 with
        | false => cases ok_val_inj hRes
        | true =>
          simp only [↓reduceIte] at hRes
          obtain ⟨b2, hFitB, hRes⟩ := rustm_bind_eq_ok hRes
          cases b2 with
          | false => cases ok_val_inj hRes
          | true =>
            simp only [↓reduceIte] at hRes
            obtain ⟨b3, hDiv, hRes⟩ := rustm_bind_eq_ok hRes
            cases b3 with
            | false => cases ok_val_inj hRes
            | true =>
              simp only [↓reduceIte] at hRes
              obtain ⟨⟨lo', hi'⟩, hRange, hRes⟩ := rustm_bind_eq_ok hRes
              have hEq := Option.some.inj (ok_val_inj hRes)
              have hL := (Prod.mk.inj hEq).1; have hH := (Prod.mk.inj hEq).2
              subst hL; subst hH
              have ⟨_, hExact⟩ := int_prim_range_exact kind lo' hi' hRange
              have hLoEq : lo'.val = (VerifyIntRange kind).1 := congrArg Prod.fst hExact
              have hHiEq : hi'.val = (VerifyIntRange kind).2 := congrArg Prod.snd hExact
              have hInA := (interval_fits_prim_sound la ha kind hFitA).2 (env lhs.val) hA1 hA2
              have hR := tmod_in_range_of_div_safe kind (env lhs.val) (env rhs.val) hInA
              dsimp only [EvalArith]; omega

private theorem vc_step_arith_tail_sound (env : VcEnv) (facts : Slice VcFact)
    (facts' : alloc.vec.Vec VcFact) (dst : Std.Usize) (aop : VcArithOp)
    (kind : VerifyIntKind) (lhs rhs : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hTail : (do
      let derived ← vc_arith_result_bounds facts aop kind lhs rhs
      let next ← filter_facts_without facts dst
      match derived with
      | none => ok (true, next)
      | some p =>
        let (lo, hi) := p
        let next1 ← alloc.vec.Vec.push next (VcFact.Bounds dst lo hi)
        ok (true, next1)) = ok (true, facts')) :
    FactsHold (envUpdate env dst.val (EvalArith aop (env lhs.val) (env rhs.val))) facts'.val := by
  obtain ⟨derived, hDer, hTail⟩ := rustm_bind_eq_ok hTail
  obtain ⟨next, hFilt, hTail⟩ := rustm_bind_eq_ok hTail
  have hF := filter_facts_without_sound env facts dst next
    (EvalArith aop (env lhs.val) (env rhs.val)) hFacts hFilt
  cases derived with
  | none =>
    have hEq := (Prod.mk.inj (ok_val_inj hTail)).2; subst hEq; exact hF
  | some p =>
    rcases p with ⟨lo, hi⟩
    dsimp only at hTail
    obtain ⟨next1, hPush, hTail⟩ := rustm_bind_eq_ok hTail
    have hEq := (Prod.mk.inj (ok_val_inj hTail)).2; subst hEq
    have ⟨hL, hH⟩ := vc_arith_result_bounds_sound env facts aop kind lhs rhs lo hi hFacts hDer
    have hVal := vec_push_val next next1 (.Bounds dst lo hi) hPush
    intro g hMem
    rw [hVal, List.mem_append, List.mem_singleton] at hMem
    rcases hMem with hOld | hEqG
    · exact hF g hOld
    · rw [hEqG]; simp [FactHolds, envUpdate, hL, hH]

private theorem vc_step_neg_tail_sound (env : VcEnv) (facts : Slice VcFact)
    (facts' : alloc.vec.Vec VcFact) (dst src : Std.Usize)
    (hFacts : FactsHold env facts.val)
    (hTail : (do
      let o ← vc_var_bounds facts src
      let derived ← match o with
        | none => ok none
        | some p =>
          do
          let (lo, hi) := p
          let o1 ← core.num.I128.checked_sub 0#i128 hi
          let o2 ← core.num.I128.checked_sub 0#i128 lo
          match o1 with
          | none => ok none
          | some neg_hi =>
            match o2 with
            | none => ok none
            | some neg_lo => ok (some (neg_hi, neg_lo))
      let next ← filter_facts_without facts dst
      match derived with
      | none => ok (true, next)
      | some p =>
        let (lo, hi) := p
        let next1 ← alloc.vec.Vec.push next (VcFact.Bounds dst lo hi)
        ok (true, next1)) = ok (true, facts')) :
    FactsHold (envUpdate env dst.val (-(env src.val))) facts'.val := by
  obtain ⟨oB, hB, hTail⟩ := rustm_bind_eq_ok hTail
  obtain ⟨derived, hDer, hTail⟩ := rustm_bind_eq_ok hTail
  obtain ⟨next, hFilt, hTail⟩ := rustm_bind_eq_ok hTail
  have hF := filter_facts_without_sound env facts dst next (-(env src.val)) hFacts hFilt
  cases derived with
  | none =>
    have hEq := (Prod.mk.inj (ok_val_inj hTail)).2; subst hEq; exact hF
  | some p =>
    rcases p with ⟨dlo, dhi⟩
    dsimp only at hTail
    obtain ⟨next1, hPush, hTail⟩ := rustm_bind_eq_ok hTail
    have hEq := (Prod.mk.inj (ok_val_inj hTail)).2; subst hEq
    have hBound : dlo.val ≤ -(env src.val) ∧ -(env src.val) ≤ dhi.val := by
      cases oB with
      | none => cases ok_val_inj hDer
      | some bp =>
        rcases bp with ⟨lo, hi⟩
        dsimp only at hDer
        obtain ⟨o1, hNH, hDer⟩ := rustm_bind_eq_ok hDer
        obtain ⟨o2, hNL, hDer⟩ := rustm_bind_eq_ok hDer
        cases o1 with
        | none => cases ok_val_inj hDer
        | some neg_hi =>
          cases o2 with
          | none => cases ok_val_inj hDer
          | some neg_lo =>
            have hEqP := Option.some.inj (ok_val_inj hDer)
            have h1 := (Prod.mk.inj hEqP).1; have h2 := (Prod.mk.inj hEqP).2
            subst h1; subst h2
            have ⟨hBL, hBH⟩ := vc_var_bounds_sound env facts src lo hi hFacts hB
            have hNHV := i128_checked_neg_some hNH
            have hNLV := i128_checked_neg_some hNL
            omega
    have hVal := vec_push_val next next1 (.Bounds dst dlo dhi) hPush
    intro g hMem
    rw [hVal, List.mem_append, List.mem_singleton] at hMem
    rcases hMem with hOld | hEqG
    · exact hF g hOld
    · rw [hEqG]; simp [FactHolds, envUpdate, hBound.1, hBound.2]

/-- **Theorem 6 (`vc_step_op_sound`)**:
    Whenever `FactsHold env facts.val` and `vc_step_op facts op = ok (true, facts')`,
    `op` is safe under `env` (`OpSafe env op`) and every post-state `env'` satisfying
    `EvalOp env op env'` preserves `FactsHold env' facts'.val`. -/
theorem vc_step_op_sound (env : VcEnv) (facts facts' : alloc.vec.Vec VcFact) (op : VcOp)
    (hFacts : FactsHold env facts.val)
    (hStep : vc_step_op facts op = ok (true, facts')) :
    OpSafe env op ∧ ∀ env', EvalOp env op env' → FactsHold env' facts'.val := by
  unfold vc_step_op at hStep
  cases op with
  | Const dst val =>
    dsimp only at hStep
    rw [vec_deref_eq, bind_ok] at hStep
    obtain ⟨next, hFilt, hStep⟩ := rustm_bind_eq_ok hStep
    obtain ⟨next1, hPush, hStep⟩ := rustm_bind_eq_ok hStep
    have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
    refine ⟨trivial, fun env' hEval => ?_⟩
    rw [hEval]
    have hF := filter_facts_without_sound env (vecAsSlice facts) dst next val.val hFacts hFilt
    have hVal := vec_push_val next next1 (.Bounds dst val val) hPush
    intro g hMem
    rw [hVal, List.mem_append, List.mem_singleton] at hMem
    rcases hMem with hOld | hEqG
    · exact hF g hOld
    · rw [hEqG]; simp [FactHolds, envUpdate]
  | Copy dst src =>
    dsimp only at hStep
    by_cases hEqDS : dst = src
    · subst hEqDS
      simp only [↓reduceIte] at hStep
      have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
      refine ⟨trivial, fun env' hEval => ?_⟩
      have hEnvEq : env' = env := by
        rw [hEval]; funext x; simp only [envUpdate]; split <;> [subst_vars; rfl]; rfl
      rw [hEnvEq]; exact hFacts
    · simp only [hEqDS, ↓reduceIte] at hStep
      rw [vec_deref_eq, bind_ok] at hStep
      obtain ⟨srcB, hSB, hStep⟩ := rustm_bind_eq_ok hStep
      obtain ⟨next, hFilt, hStep⟩ := rustm_bind_eq_ok hStep
      obtain ⟨next1, hPush1, hStep⟩ := rustm_bind_eq_ok hStep
      have hSrcNeDst : src.val ≠ dst.val := fun h => hEqDS (usize_eq_of_val_eq h.symm)
      have hF1 : FactsHold (envUpdate env dst.val (env src.val)) next1.val := by
        have hF := filter_facts_without_sound env (vecAsSlice facts) dst next (env src.val) hFacts hFilt
        have hVal := vec_push_val next next1 (.EqVar dst src) hPush1
        intro g hMem
        rw [hVal, List.mem_append, List.mem_singleton] at hMem
        rcases hMem with hOld | hEqG
        · exact hF g hOld
        · rw [hEqG]; simp [FactHolds, envUpdate, hSrcNeDst]
      cases srcB with
      | none =>
        have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
        refine ⟨trivial, fun env' hEval => ?_⟩
        rw [hEval]; exact hF1
      | some p =>
        rcases p with ⟨lo, hi⟩
        dsimp only at hStep
        obtain ⟨next2, hPush2, hStep⟩ := rustm_bind_eq_ok hStep
        have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
        refine ⟨trivial, fun env' hEval => ?_⟩
        rw [hEval]
        have ⟨hL, hH⟩ := vc_var_bounds_sound env (vecAsSlice facts) src lo hi hFacts hSB
        have hVal := vec_push_val next1 next2 (.Bounds dst lo hi) hPush2
        intro g hMem
        rw [hVal, List.mem_append, List.mem_singleton] at hMem
        rcases hMem with hOld | hEqG
        · exact hF1 g hOld
        · rw [hEqG]; simp [FactHolds, envUpdate, hL, hH]
  | Arith dst aop kind lhs rhs elide_overflow elide_div =>
    dsimp only at hStep
    cases elide_overflow with
    | true =>
      simp only [↓reduceIte, vec_deref_eq, bind_ok] at hStep
      obtain ⟨bOv, hOv, hStep⟩ := rustm_bind_eq_ok hStep
      cases bOv with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hStep
        exact absurd (Prod.mk.inj (ok_val_inj hStep)).1 (by decide)
      | true =>
        simp only [↓reduceIte] at hStep
        have hOvS := vc_check_arith_no_overflow_sound env (vecAsSlice facts) aop kind lhs rhs hFacts hOv
        cases elide_div with
        | true =>
          simp only [↓reduceIte] at hStep
          obtain ⟨bDiv, hDiv, hStep⟩ := rustm_bind_eq_ok hStep
          cases bDiv with
          | false =>
            simp only [Bool.false_eq_true, ↓reduceIte] at hStep
            exact absurd (Prod.mk.inj (ok_val_inj hStep)).1 (by decide)
          | true =>
            simp only [↓reduceIte] at hStep
            have hDivS := vc_check_div_safe_sound env (vecAsSlice facts) kind lhs rhs hFacts hDiv
            dsimp only [OpSafe]
            refine ⟨⟨fun _ => hOvS, fun _ => hDivS⟩, fun env' hEval => ?_⟩
            rw [hEval]
            exact vc_step_arith_tail_sound env (vecAsSlice facts) facts' dst aop kind lhs rhs hFacts hStep
        | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hStep
          dsimp only [OpSafe]
          refine ⟨⟨fun _ => hOvS, (fun h => by cases h)⟩, fun env' hEval => ?_⟩
          rw [hEval]
          exact vc_step_arith_tail_sound env (vecAsSlice facts) facts' dst aop kind lhs rhs hFacts hStep
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte] at hStep
      cases elide_div with
      | true =>
        simp only [↓reduceIte, vec_deref_eq, bind_ok] at hStep
        obtain ⟨bDiv, hDiv, hStep⟩ := rustm_bind_eq_ok hStep
        cases bDiv with
        | false =>
          simp only [Bool.false_eq_true, ↓reduceIte] at hStep
          exact absurd (Prod.mk.inj (ok_val_inj hStep)).1 (by decide)
        | true =>
          simp only [↓reduceIte] at hStep
          have hDivS := vc_check_div_safe_sound env (vecAsSlice facts) kind lhs rhs hFacts hDiv
          dsimp only [OpSafe]
          refine ⟨⟨(fun h => by cases h), fun _ => hDivS⟩, fun env' hEval => ?_⟩
          rw [hEval]
          exact vc_step_arith_tail_sound env (vecAsSlice facts) facts' dst aop kind lhs rhs hFacts hStep
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte, vec_deref_eq, bind_ok] at hStep
        dsimp only [OpSafe]
        refine ⟨⟨(fun h => by cases h), (fun h => by cases h)⟩, fun env' hEval => ?_⟩
        rw [hEval]
        exact vc_step_arith_tail_sound env (vecAsSlice facts) facts' dst aop kind lhs rhs hFacts hStep
  | Neg dst kind src elide_overflow =>
    dsimp only at hStep
    cases elide_overflow with
    | true =>
      simp only [↓reduceIte, vec_deref_eq, bind_ok] at hStep
      obtain ⟨bOv, hOv, hStep⟩ := rustm_bind_eq_ok hStep
      cases bOv with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hStep
        exact absurd (Prod.mk.inj (ok_val_inj hStep)).1 (by decide)
      | true =>
        simp only [↓reduceIte] at hStep
        have hOvS := vc_check_neg_no_overflow_sound env (vecAsSlice facts) kind src hFacts hOv
        dsimp only [OpSafe]
        refine ⟨fun _ => hOvS, fun env' hEval => ?_⟩
        rw [hEval]
        exact vc_step_neg_tail_sound env (vecAsSlice facts) facts' dst src hFacts hStep
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte, vec_deref_eq, bind_ok] at hStep
      dsimp only [OpSafe]
      refine ⟨(fun h => by cases h), fun env' hEval => ?_⟩
      rw [hEval]
      exact vc_step_neg_tail_sound env (vecAsSlice facts) facts' dst src hFacts hStep
  | ListAt dst len_var idx_var elide_bounds =>
    dsimp only at hStep
    cases elide_bounds with
    | true =>
      simp only [↓reduceIte, vec_deref_eq, bind_ok] at hStep
      obtain ⟨bSafe, hSafe, hStep⟩ := rustm_bind_eq_ok hStep
      cases bSafe with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hStep
        exact absurd (Prod.mk.inj (ok_val_inj hStep)).1 (by decide)
      | true =>
        simp only [↓reduceIte] at hStep
        obtain ⟨next, hFilt, hStep⟩ := rustm_bind_eq_ok hStep
        have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
        have hBS := vc_check_bounds_safe_sound env (vecAsSlice facts) len_var idx_var hFacts hSafe
        dsimp only [OpSafe]
        refine ⟨fun _ => hBS, fun env' ⟨v, hEval⟩ => ?_⟩
        rw [hEval]
        exact filter_facts_without_sound env (vecAsSlice facts) dst next v hFacts hFilt
    | false =>
      simp only [Bool.false_eq_true, ↓reduceIte, vec_deref_eq, bind_ok] at hStep
      obtain ⟨next, hFilt, hStep⟩ := rustm_bind_eq_ok hStep
      have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
      dsimp only [OpSafe]
      refine ⟨(fun h => by cases h), fun env' ⟨v, hEval⟩ => ?_⟩
      rw [hEval]
      exact filter_facts_without_sound env (vecAsSlice facts) dst next v hFacts hFilt
  | Cmp dst cmpOp lhs rhs =>
    dsimp only at hStep
    rw [vec_deref_eq, bind_ok] at hStep
    obtain ⟨next, hFilt, hStep⟩ := rustm_bind_eq_ok hStep
    obtain ⟨next1, hPush, hStep⟩ := rustm_bind_eq_ok hStep
    have hEq := (Prod.mk.inj (ok_val_inj hStep)).2; subst hEq
    refine ⟨trivial, fun env' hEval => ?_⟩
    rw [hEval]
    set cv : Int := if EvalCmpOp cmpOp (env lhs.val) (env rhs.val) then 1 else 0
    have hF := filter_facts_without_sound env (vecAsSlice facts) dst next cv hFacts hFilt
    have hVal := vec_push_val next next1 (.Bounds dst 0#i128 1#i128) hPush
    intro g hMem
    rw [hVal, List.mem_append, List.mem_singleton] at hMem
    rcases hMem with hOld | hEqG
    · exact hF g hOld
    · rw [hEqG]
      have h0 : (0#i128 : Std.I128).val = 0 := by decide
      have h1 : (1#i128 : Std.I128).val = 1 := by decide
      simp only [FactHolds, envUpdate, ↓reduceIte, h0, h1]
      dsimp only [cv]; split <;> omega
  | AssertGoal fact =>
    dsimp only at hStep
    rw [vec_deref_eq, bind_ok] at hStep
    obtain ⟨b, hH, hStep⟩ := rustm_bind_eq_ok hStep
    have hPair := ok_val_inj hStep
    have hB : b = true := (Prod.mk.inj hPair).1
    have hEq : facts = facts' := (Prod.mk.inj hPair).2
    subst hB; subst hEq
    refine ⟨vc_fact_holds_from_sound env (vecAsSlice facts) fact hFacts hH, fun env' hEval => ?_⟩
    rw [hEval]; exact hFacts

private theorem vc_step_ops_loop_sound (ops : Slice VcOp) :
    ∀ (k : Nat) (env : VcEnv) (idx : Std.Usize) (facts facts' : alloc.vec.Vec VcFact),
      ops.val.length - idx.val = k →
      FactsHold env facts.val →
      vc_step_ops_loop idx facts ops = ok (true, facts') →
      OpsSafe env (ops.val.drop idx.val) ∧
      ∀ env', EvalOps env (ops.val.drop idx.val) env' → FactsHold env' facts'.val := by
  intro k
  induction k with
  | zero =>
    intro env idx facts facts' hK hFacts hLoop
    unfold vc_step_ops_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_step_ops_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases ops idx with ⟨hIn, _⟩ | ⟨hGe, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hBody
      have hCf := (ok_val_inj hBody).symm; subst hCf
      have hEq := (Prod.mk.inj (ok_val_inj hCont)).2; subst hEq
      have hDrop : ops.val.drop idx.val = [] := List.drop_eq_nil_iff.mpr hGe
      rw [hDrop]
      exact ⟨trivial, fun env' hEval => by rw [hEval]; exact hFacts⟩
  | succ k ih =>
    intro env idx facts facts' hK hFacts hLoop
    unfold vc_step_ops_loop at hLoop; rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold vc_step_ops_loop.body at hBody
    dsimp only at hBody
    rcases slice_get_cases ops idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok] at hBody
      obtain ⟨⟨b, facts1⟩, hStep, hBody⟩ := rustm_bind_eq_ok hBody
      change (if b = true then _ else _) = ok cf at hBody
      cases b with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        exact absurd (Prod.mk.inj (ok_val_inj hCont)).1 (by decide)
      | true =>
        simp only [↓reduceIte] at hBody
        obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
        have hCf := (ok_val_inj hBody).symm; subst hCf
        have hIdxLtMax : idx.val < Usize.max := by
          have hLenLe := ops.property; omega
        have hIdx1 := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
        have ⟨hOpSafe, hOpPost⟩ := vc_step_op_sound env facts facts1 (ops.val[idx.val]'hIn) hFacts hStep
        have hDrop : ops.val.drop idx.val = (ops.val[idx.val]'hIn) :: ops.val.drop idx1.val := by
          rw [hIdx1, List.drop_eq_getElem_cons hIn]
        rw [hDrop]
        constructor
        · refine ⟨hOpSafe, fun env1 hEval1 => ?_⟩
          exact (ih env1 idx1 facts1 facts' (by omega) (hOpPost env1 hEval1) hCont).1
        · intro env' ⟨env1, hEval1, hEvalRest⟩
          exact (ih env1 idx1 facts1 facts' (by omega) (hOpPost env1 hEval1) hCont).2 env' hEvalRest
    · omega

private theorem vc_step_ops_sound (env : VcEnv) (facts facts' : alloc.vec.Vec VcFact) (ops : Slice VcOp)
    (hFacts : FactsHold env facts.val)
    (hStep : vc_step_ops facts ops = ok (true, facts')) :
    OpsSafe env ops.val ∧
    ∀ env', EvalOps env ops.val env' → FactsHold env' facts'.val := by
  have h0 : (0#usize : Std.Usize).val = 0 := by decide
  have hRes := vc_step_ops_loop_sound ops (ops.val.length - (0#usize : Std.Usize).val)
    env 0#usize facts facts' rfl hFacts hStep
  simpa [h0] using hRes

private theorem vc_branch_fact_sound (env : VcEnv) (facts : Slice VcFact)
    (lhs rhs : Std.Usize) (op : VerifyCmpOp) (truth : Bool) (f : VcFact)
    (hFacts : FactsHold env facts.val)
    (hCmp : EvalCmpOp op (env lhs.val) (env rhs.val) = truth)
    (hBranch : vc_branch_fact facts lhs rhs op truth = ok (some f)) :
    FactHolds env f := by
  unfold vc_branch_fact at hBranch
  obtain ⟨oShape, hNorm, hBranch⟩ := rustm_bind_eq_ok hBranch
  cases oShape with
  | none => cases ok_val_inj hBranch
  | some shape =>
    have hShape := (normalize_cmp_fact_int_sound op truth shape (env lhs.val) (env rhs.val) hNorm).mpr hCmp
    cases shape with
    | Eq =>
      have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
      exact hShape
    | Ne =>
      dsimp only at hBranch
      obtain ⟨o1, hC1, hBranch⟩ := rustm_bind_eq_ok hBranch
      cases o1 with
      | some c =>
        have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
        have hR := vc_var_const_sound env facts rhs c hFacts hC1
        dsimp only [FactHolds, EvalFactShape] at hShape ⊢; omega
      | none =>
        dsimp only at hBranch
        obtain ⟨o2, hC2, hBranch⟩ := rustm_bind_eq_ok hBranch
        cases o2 with
        | none => cases ok_val_inj hBranch
        | some c =>
          have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
          have hL := vc_var_const_sound env facts lhs c hFacts hC2
          dsimp only [FactHolds, EvalFactShape] at hShape ⊢; omega
    | Lt =>
      have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
      exact hShape
    | Le =>
      have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
      exact hShape
    | GtSwapped =>
      have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
      exact hShape
    | GeSwapped =>
      have hEq := Option.some.inj (ok_val_inj hBranch); subst hEq
      exact hShape

/-- **Theorem 7 (`vc_check_program_sound`, Headline Theorem)**:
    Whenever `FactsHold env init_facts.val` and
    `vc_check_program nodes root init_facts fuel = ok true`, the program
    starting at `root` satisfies `ProgramSafeAndEnsures nodes root env fuel.val`:
    every elided overflow/div/bounds check is safe, every `AssertGoal` holds,
    and every `Return` path satisfies its `ensures` postcondition. -/
theorem vc_check_program_sound (nodes : Slice VcNode) :
    ∀ (k : Nat) (root : Std.Usize) (init_facts : Slice VcFact) (fuel : Std.Usize) (env : VcEnv),
      fuel.val = k →
      FactsHold env init_facts.val →
      vc_check_program nodes root init_facts fuel = ok true →
      ProgramSafeAndEnsures nodes root env k := by
  intro k
  induction k with
  | zero =>
    intro root init_facts fuel env hK _ hProg
    unfold vc_check_program at hProg
    have hZero : fuel = 0#usize := usize_eq_of_val_eq (by simpa using hK)
    simp only [hZero, ↓reduceIte] at hProg
    exact absurd (ok_val_inj hProg) (by decide)
  | succ k ih =>
    intro root init_facts fuel env hK hInit hProg
    unfold vc_check_program at hProg
    have hNotZero : fuel ≠ 0#usize := by
      intro hZ
      have hVal : fuel.val = 0 := by simpa using congrArg UScalar.val hZ
      omega
    simp only [hNotZero, ↓reduceIte] at hProg
    rcases slice_get_cases nodes root with ⟨hR, hGet⟩ | ⟨_, hGet⟩
    · rw [hGet, bind_ok] at hProg
      dsimp only at hProg
      obtain ⟨facts, hClone, hProg⟩ := rustm_bind_eq_ok hProg
      rw [vec_deref_eq, bind_ok] at hProg
      obtain ⟨⟨bOps, facts1⟩, hStepOps, hProg⟩ := rustm_bind_eq_ok hProg
      change (if bOps = true then _ else _) = ok true at hProg
      cases bOps with
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hProg
        exact absurd (ok_val_inj hProg) (by decide)
      | true =>
        simp only [↓reduceIte] at hProg
        have hFactsInit := clone_facts_sound env init_facts facts hInit hClone
        have ⟨hOpsSafe, hOpsPost⟩ := vc_step_ops_sound env facts facts1
          (vecAsSlice (nodes.val[root.val]'hR).ops) hFactsInit hStepOps
        refine ⟨hR, hOpsSafe, fun env' hEvalOps => ?_⟩
        have hFacts1 := hOpsPost env' hEvalOps
        cases hTerm : (nodes.val[root.val]'hR).term with
        | Return ret_var post =>
          rw [hTerm] at hProg
          dsimp only at hProg
          rw [vec_deref_eq, bind_ok] at hProg
          exact vc_fact_holds_from_sound env' (vecAsSlice facts1) post hFacts1 hProg
        | Branch lhs rhs op then_idx else_idx =>
          rw [hTerm] at hProg
          dsimp only at hProg
          obtain ⟨next_fuel, hSub, hProg⟩ := rustm_bind_eq_ok hProg
          have hNFVal : next_fuel.val = k := by
            have := usize_saturating_sub_one_val fuel next_fuel (by omega) hSub
            omega
          rw [vec_deref_eq, bind_ok] at hProg
          obtain ⟨vThen, hCloneThen, hProg⟩ := rustm_bind_eq_ok hProg
          obtain ⟨oThen, hBrThen, hProg⟩ := rustm_bind_eq_ok hProg
          obtain ⟨then_facts, hPushThen, hProg⟩ := rustm_bind_eq_ok hProg
          rw [vec_deref_eq, bind_ok] at hProg
          obtain ⟨bThen, hProgThen, hProg⟩ := rustm_bind_eq_ok hProg
          cases bThen with
          | false =>
            simp only [Bool.false_eq_true, ↓reduceIte] at hProg
            exact absurd (ok_val_inj hProg) (by decide)
          | true =>
            simp only [↓reduceIte] at hProg
            obtain ⟨vElse, hCloneElse, hProg⟩ := rustm_bind_eq_ok hProg
            obtain ⟨oElse, hBrElse, hProg⟩ := rustm_bind_eq_ok hProg
            obtain ⟨else_facts, hPushElse, hProg⟩ := rustm_bind_eq_ok hProg
            rw [vec_deref_eq, bind_ok] at hProg
            constructor
            · intro hCmpTrue
              have hVThen := clone_facts_sound env' (vecAsSlice facts1) vThen hFacts1 hCloneThen
              have hTF := push_opt_fact_sound env' vThen then_facts oThen hVThen
                (fun f hF => by
                  rw [hF] at hBrThen
                  exact vc_branch_fact_sound env' (vecAsSlice facts1) lhs rhs op true f
                    hFacts1 hCmpTrue hBrThen) hPushThen
              exact ih then_idx (vecAsSlice then_facts) next_fuel env' hNFVal hTF hProgThen
            · intro hCmpFalse
              have hVElse := clone_facts_sound env' (vecAsSlice facts1) vElse hFacts1 hCloneElse
              have hEF := push_opt_fact_sound env' vElse else_facts oElse hVElse
                (fun f hF => by
                  rw [hF] at hBrElse
                  exact vc_branch_fact_sound env' (vecAsSlice facts1) lhs rhs op false f
                    hFacts1 hCmpFalse hBrElse) hPushElse
              exact ih else_idx (vecAsSlice else_facts) next_fuel env' hNFVal hEF hProg
    · rw [hGet, bind_ok] at hProg
      exact absurd (ok_val_inj hProg) (by decide)

end BuriKernel.Verification.VerifyVc
