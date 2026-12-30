import BuriKernel.Verification.VerifyCoreSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Verifier TCB Core Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.verify_core.*`), called directly by
`crates/verify/src/{cycles,domain,extract,refinement}.rs`:

1. `int_prim_range_exact`: exact two's-complement / unsigned range and `lo ≤ hi`
   for every `VerifyIntKind`.
2. `int_fits_prim_iff_in_range`: `int_fits_prim value kind = ok true` iff
   `value.val` lies inside `VerifyIntRange kind`.
3. `interval_fits_prim_sound`: if `interval_fits_prim lo hi kind = ok true`,
   every integer in `[lo, hi]` lies inside `VerifyIntRange kind`.
4. `normalize_cmp_fact_float_none` & `normalize_cmp_fact_int_sound`:
   floating-point comparisons are always rejected (NaN-safe), and normalized
   integer comparison facts are logically equivalent to `(EvalCmpOp op a b = truth)`.
5. `interval_add_lo_sound`, `interval_add_hi_sound`, `interval_sub_lo_sound`,
   `interval_sub_hi_sound`, `interval_mul_nonneg_const_lo_sound`,
   `interval_mul_nonneg_const_hi_sound`, `interval_mul_nonneg_hi_sound`,
   `interval_is_contradictory_sound`: overflow-checked interval arithmetic
   soundness over mathematical `Int`.
6. `verify_scc_order_sound` & `verify_scc_cycle_same_scc`: any verified CSR
   SCC assignment is non-increasing along every edge and path, so any directed
   cycle lies completely within a single SCC (cannot bypass mutual-recursion
   detection).
7. `mutual_cycle_requires_decreases` & `cycle_requires_measure`: any function
   in a tracked cycle requires a valid termination measure, and mutual cycles
   strictly require `decreases`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.verify_core
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.VerifyCore

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem i128_min_val : (core.num.I128.MIN : Std.I128).val = -(2 ^ 127 : Int) := by
  unfold core.num.I128.MIN
  simp [IScalar.val, I128.rMin]

private theorem i128_max_val : (core.num.I128.MAX : Std.I128).val = (2 ^ 127 : Int) - 1 := by
  unfold core.num.I128.MAX
  simp [IScalar.val, I128.rMax]

private theorem i128_const_vals :
    ((-128)#i128 : Std.I128).val = -128 ∧
    (127#i128 : Std.I128).val = 127 ∧
    ((-32768)#i128 : Std.I128).val = -32768 ∧
    (32767#i128 : Std.I128).val = 32767 ∧
    ((-2147483648)#i128 : Std.I128).val = -2147483648 ∧
    (2147483647#i128 : Std.I128).val = 2147483647 ∧
    ((-9223372036854775808)#i128 : Std.I128).val = -9223372036854775808 ∧
    (9223372036854775807#i128 : Std.I128).val = 9223372036854775807 ∧
    (0#i128 : Std.I128).val = 0 ∧
    (255#i128 : Std.I128).val = 255 ∧
    (65535#i128 : Std.I128).val = 65535 ∧
    (4294967295#i128 : Std.I128).val = 4294967295 ∧
    (18446744073709551615#i128 : Std.I128).val = 18446744073709551615 := by
  decide

private theorem int_prim_range_total (kind : VerifyIntKind) :
    ∃ lo hi, int_prim_range kind = ok (lo, hi) := by
  cases kind <;> exact ⟨_, _, rfl⟩

/-- **Theorem 1 (`int_prim_range_exact`)**:
    For every `VerifyIntKind`, `int_prim_range kind` returns `(lo, hi)` with
    `lo.val ≤ hi.val` matching the exact mathematical range `VerifyIntRange kind`. -/
theorem int_prim_range_exact (kind : VerifyIntKind) (lo hi : Std.I128)
    (hRange : int_prim_range kind = ok (lo, hi)) :
    lo.val ≤ hi.val ∧ (lo.val, hi.val) = VerifyIntRange kind := by
  have hMin := i128_min_val
  have hMax := i128_max_val
  have ⟨hI8Min, hI8Max, hI16Min, hI16Max, hI32Min, hI32Max, hI64Min, hI64Max,
        hZero, hU8Max, hU16Max, hU32Max, hU64Max⟩ := i128_const_vals
  unfold int_prim_range at hRange
  unfold VerifyIntRange
  cases kind <;>
    (have hEq := ok_val_inj hRange
     have hLo := (Prod.mk.inj hEq).1.symm
     have hHi := (Prod.mk.inj hEq).2.symm
     subst hLo; subst hHi
     simp only [hMin, hMax, hI8Min, hI8Max, hI16Min, hI16Max, hI32Min, hI32Max,
       hI64Min, hI64Max, hZero, hU8Max, hU16Max, hU32Max, hU64Max]
     constructor <;> decide)

/-- **Theorem 2 (`int_fits_prim_iff_in_range`)**:
    `int_fits_prim value kind = ok true` holds iff `value.val` lies inside
    `VerifyIntRange kind`. -/
theorem int_fits_prim_iff_in_range (value : Std.I128) (kind : VerifyIntKind) :
    int_fits_prim value kind = ok true ↔
      (VerifyIntRange kind).1 ≤ value.val ∧ value.val ≤ (VerifyIntRange kind).2 := by
  obtain ⟨lo, hi, hR⟩ := int_prim_range_total kind
  have ⟨_, hExact⟩ := int_prim_range_exact kind lo hi hR
  have hLo : lo.val = (VerifyIntRange kind).1 := congrArg Prod.fst hExact
  have hHi : hi.val = (VerifyIntRange kind).2 := congrArg Prod.snd hExact
  unfold int_fits_prim
  rw [hR, bind_ok]
  simp only [ge_iff_le]
  constructor
  · intro hOk
    have hBool := ok_val_inj hOk
    rw [Bool.and_eq_true] at hBool
    have h1 : lo ≤ value := of_decide_eq_true hBool.1
    have h2 : value ≤ hi := of_decide_eq_true hBool.2
    rw [IScalar.le_equiv] at h1 h2
    omega
  · intro ⟨h1, h2⟩
    simp only [IScalar.le_equiv]
    have h1' : lo.val ≤ value.val := by omega
    have h2' : value.val ≤ hi.val := by omega
    simp [h1', h2']

/-- **Theorem 3 (`interval_fits_prim_sound`)**:
    If `interval_fits_prim lo hi kind = ok true`, then `lo ≤ hi` and every
    mathematical integer `x ∈ [lo, hi]` lies inside `VerifyIntRange kind`. -/
theorem interval_fits_prim_sound (lo hi : Std.I128) (kind : VerifyIntKind)
    (hFits : interval_fits_prim lo hi kind = ok true) :
    lo.val ≤ hi.val ∧
    ∀ x : Int, lo.val ≤ x → x ≤ hi.val →
      (VerifyIntRange kind).1 ≤ x ∧ x ≤ (VerifyIntRange kind).2 := by
  obtain ⟨minV, maxV, hR⟩ := int_prim_range_total kind
  have ⟨_, hExact⟩ := int_prim_range_exact kind minV maxV hR
  have hMin : minV.val = (VerifyIntRange kind).1 := congrArg Prod.fst hExact
  have hMax : maxV.val = (VerifyIntRange kind).2 := congrArg Prod.snd hExact
  unfold interval_fits_prim at hFits
  rw [hR, bind_ok] at hFits
  have hBool := ok_val_inj hFits
  simp only [Bool.and_eq_true, ge_iff_le] at hBool
  have hLoHi : lo ≤ hi := of_decide_eq_true hBool.1.1
  have hLoMin : minV ≤ lo := of_decide_eq_true hBool.1.2
  have hHiMax : hi ≤ maxV := of_decide_eq_true hBool.2
  rw [IScalar.le_equiv] at hLoHi hLoMin hHiMax
  refine ⟨hLoHi, ?_⟩
  intro x hLx hHx
  omega

/-- **Theorem 4 (`normalize_cmp_fact_float_none`)**:
    Floating-point comparisons are always rejected by `normalize_cmp_fact`
    (NaN breaks reflexivity and trichotomy). -/
theorem normalize_cmp_fact_float_none (op : VerifyCmpOp) (truth : Bool) :
    normalize_cmp_fact op VerifyPrimClass.Float truth = ok core.option.Option.None := by
  rfl

/-- **Theorem 5 (`normalize_cmp_fact_int_sound`)**:
    For every integer comparison `(op, truth)`, `normalize_cmp_fact` produces a
    fact shape whose mathematical semantics over `Int` is logically equivalent
    to `EvalCmpOp op a b = truth`. -/
theorem normalize_cmp_fact_int_sound
    (op : VerifyCmpOp) (truth : Bool) (shape : VerifyFactShape) (a b : Int)
    (hNorm : normalize_cmp_fact op VerifyPrimClass.Integer truth =
      ok (core.option.Option.Some shape)) :
    EvalFactShape shape a b ↔ (EvalCmpOp op a b = truth) := by
  unfold normalize_cmp_fact at hNorm
  cases op <;> cases truth <;>
    (simp only [↓reduceIte, Bool.false_eq_true] at hNorm
     have hEq := Option.some.inj (ok_val_inj hNorm)
     subst hEq
     unfold EvalFactShape EvalCmpOp
     simp only [decide_eq_true_eq, decide_eq_false_iff_not]
     try omega)

private theorem i128_checked_add_some {x y z : Std.I128}
    (hAdd : core.num.I128.checked_add x y = ok (core.option.Option.Some z)) :
    z.val = x.val + y.val := by
  simp only [core.num.I128.checked_add, core.num.I128.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_i128] at hAdd
  obtain ⟨⟨res, ov⟩, hOvOk, hAfter⟩ := rustm_bind_eq_ok hAdd
  have hPair := ok_val_inj hOvOk
  have hRes := (Prod.mk.inj hPair).1.symm
  have hOv := (Prod.mk.inj hPair).2.symm
  cases ov with
  | true => simp at hAfter
  | false =>
    simp at hAfter
    have hZ : z = res := hAfter.symm
    have hNoOv : (IScalar.overflowing_add x y).2 = false := hOv.symm
    simp only [IScalar.overflowing_add, BitVec.saddOverflow,
      Bool.or_eq_false_iff, decide_eq_false_iff_not] at hNoOv
    have h1 := not_lt.mp hNoOv.2
    have h2 := not_le.mp hNoOv.1
    rw [hZ, hRes]
    change (x.bv + y.bv).toInt = x.bv.toInt + y.bv.toInt
    rw [BitVec.toInt_add]
    exact Int.bmod_eq_of_le (by simpa [IScalarTy.numBits] using h1)
      (by simpa [IScalarTy.numBits] using h2)

private theorem i128_checked_sub_some {x y z : Std.I128}
    (hSub : core.num.I128.checked_sub x y = ok (core.option.Option.Some z)) :
    z.val = x.val - y.val := by
  simp only [core.num.I128.checked_sub, core.num.I128.overflowing_sub,
    rust_primitives.arithmetic.overflowing_sub_i128] at hSub
  obtain ⟨⟨res, ov⟩, hOvOk, hAfter⟩ := rustm_bind_eq_ok hSub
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
    change (BitVec.ofInt 128 (x.val - y.val)).toInt = x.val - y.val
    rw [BitVec.toInt_ofInt]
    exact Int.bmod_eq_of_le (by omega) (by omega)

private theorem i128_checked_mul_some {x y z : Std.I128}
    (hMul : core.num.I128.checked_mul x y = ok (core.option.Option.Some z)) :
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

/-- **Theorem 6 (`interval_add_lo_sound`)**:
    Overflow-checked addition lower bound is sound over mathematical `Int`. -/
theorem interval_add_lo_sound (la lb s : Std.I128) (a b : Int)
    (hA : la.val ≤ a) (hB : lb.val ≤ b)
    (hAdd : interval_add_lo la lb = ok (core.option.Option.Some s)) :
    s.val ≤ a + b := by
  have hEq := i128_checked_add_some hAdd
  omega

/-- **Theorem 7 (`interval_add_hi_sound`)**:
    Overflow-checked addition upper bound is sound over mathematical `Int`. -/
theorem interval_add_hi_sound (ha hb s : Std.I128) (a b : Int)
    (hA : a ≤ ha.val) (hB : b ≤ hb.val)
    (hAdd : interval_add_hi ha hb = ok (core.option.Option.Some s)) :
    a + b ≤ s.val := by
  have hEq := i128_checked_add_some hAdd
  omega

/-- **Theorem 8 (`interval_sub_lo_sound`)**:
    Overflow-checked subtraction lower bound is sound over mathematical `Int`. -/
theorem interval_sub_lo_sound (la hb d : Std.I128) (a b : Int)
    (hA : la.val ≤ a) (hB : b ≤ hb.val)
    (hSub : interval_sub_lo la hb = ok (core.option.Option.Some d)) :
    d.val ≤ a - b := by
  have hEq := i128_checked_sub_some hSub
  omega

/-- **Theorem 9 (`interval_sub_hi_sound`)**:
    Overflow-checked subtraction upper bound is sound over mathematical `Int`. -/
theorem interval_sub_hi_sound (ha lb d : Std.I128) (a b : Int)
    (hA : a ≤ ha.val) (hB : lb.val ≤ b)
    (hSub : interval_sub_hi ha lb = ok (core.option.Option.Some d)) :
    a - b ≤ d.val := by
  have hEq := i128_checked_sub_some hSub
  omega

/-- **Theorem 10 (`interval_mul_nonneg_const_lo_sound`)**:
    Scaling a lower bound by `k ≥ 0` preserves lower bounds over `Int`. -/
theorem interval_mul_nonneg_const_lo_sound (k lb p : Std.I128) (b : Int)
    (hB : lb.val ≤ b)
    (hMul : interval_mul_nonneg_const k lb = ok (core.option.Option.Some p)) :
    p.val ≤ k.val * b := by
  unfold interval_mul_nonneg_const at hMul
  by_cases hK : k >= 0#i128
  · simp only [hK, ↓reduceIte] at hMul
    have hEq := i128_checked_mul_some hMul
    have hK0 : (0 : Int) ≤ k.val := by
      have h0 : (0#i128 : Std.I128).val = 0 := by decide
      have hLe : 0#i128 ≤ k := hK
      rw [IScalar.le_equiv] at hLe
      omega
    rw [hEq]
    exact Int.mul_le_mul_of_nonneg_left hB hK0
  · simp only [hK, ↓reduceIte] at hMul
    cases ok_val_inj hMul

/-- **Theorem 11 (`interval_mul_nonneg_const_hi_sound`)**:
    Scaling an upper bound by `k ≥ 0` preserves upper bounds over `Int`. -/
theorem interval_mul_nonneg_const_hi_sound (k hb p : Std.I128) (b : Int)
    (hB : b ≤ hb.val)
    (hMul : interval_mul_nonneg_const k hb = ok (core.option.Option.Some p)) :
    k.val * b ≤ p.val := by
  unfold interval_mul_nonneg_const at hMul
  by_cases hK : k >= 0#i128
  · simp only [hK, ↓reduceIte] at hMul
    have hEq := i128_checked_mul_some hMul
    have hK0 : (0 : Int) ≤ k.val := by
      have h0 : (0#i128 : Std.I128).val = 0 := by decide
      have hLe : 0#i128 ≤ k := hK
      rw [IScalar.le_equiv] at hLe
      omega
    rw [hEq]
    exact Int.mul_le_mul_of_nonneg_left hB hK0
  · simp only [hK, ↓reduceIte] at hMul
    cases ok_val_inj hMul

/-- **Theorem 12 (`interval_mul_nonneg_hi_sound`)**:
    Product of two non-negative intervals is bounded in `[0, ha * hb]` over `Int`. -/
theorem interval_mul_nonneg_hi_sound (la ha lb hb p : Std.I128) (a b : Int)
    (hLa : la.val ≤ a) (hHa : a ≤ ha.val)
    (hLb : lb.val ≤ b) (hHb : b ≤ hb.val)
    (hMul : interval_mul_nonneg_hi la ha lb hb = ok (core.option.Option.Some p)) :
    0 ≤ a * b ∧ a * b ≤ p.val := by
  unfold interval_mul_nonneg_hi at hMul
  by_cases hG : ((la >= 0#i128) && (lb >= 0#i128)) = true
  · simp only [hG, ↓reduceIte] at hMul
    have hEq := i128_checked_mul_some hMul
    rw [Bool.and_eq_true] at hG
    have h0 : (0#i128 : Std.I128).val = 0 := by decide
    have hLa0 : (0 : Int) ≤ la.val := by
      have hLe : 0#i128 ≤ la := of_decide_eq_true hG.1
      rw [IScalar.le_equiv] at hLe
      omega
    have hLb0 : (0 : Int) ≤ lb.val := by
      have hLe : 0#i128 ≤ lb := of_decide_eq_true hG.2
      rw [IScalar.le_equiv] at hLe
      omega
    have hA0 : 0 ≤ a := by omega
    have hB0 : 0 ≤ b := by omega
    have hHa0 : 0 ≤ ha.val := by omega
    constructor
    · exact Int.mul_nonneg hA0 hB0
    · rw [hEq]
      have h1 : a * b ≤ ha.val * b := Int.mul_le_mul_of_nonneg_right hHa hB0
      have h2 : ha.val * b ≤ ha.val * hb.val := Int.mul_le_mul_of_nonneg_left hHb hHa0
      omega
  · simp only [hG] at hMul
    cases ok_val_inj hMul

/-- **Theorem 13 (`interval_is_contradictory_sound`)**:
    When `interval_is_contradictory lo hi = ok true`, no mathematical integer
    can satisfy `lo ≤ x ≤ hi`. -/
theorem interval_is_contradictory_sound (lo hi : Std.I128)
    (hContra : interval_is_contradictory lo hi = ok true) :
    ¬ ∃ x : Int, lo.val ≤ x ∧ x ≤ hi.val := by
  unfold interval_is_contradictory at hContra
  have hGt : lo > hi := of_decide_eq_true (ok_val_inj hContra)
  have hLt : hi < lo := hGt
  rw [IScalar.lt_equiv] at hLt
  intro ⟨x, h1, h2⟩
  omega

/-- **Theorem 14 (`mutual_cycle_requires_decreases`)**:
    Any function in a mutual cycle (`in_cycle = true`, `is_mutual = true`)
    satisfies `measure_required_satisfied` only when `has_decreases = true`. -/
theorem mutual_cycle_requires_decreases
    (hasDecreases hasRecTerm : Bool)
    (hSat : measure_required_satisfied true true hasDecreases hasRecTerm = ok true) :
    hasDecreases = true := by
  unfold measure_required_satisfied at hSat
  cases hasDecreases
  · simp at hSat
  · rfl

/-- **Theorem 15 (`cycle_requires_measure`)**:
    Any function in a tracked cycle (`in_cycle = true`) satisfies
    `measure_required_satisfied` only when it declares `decreases` or is
    self-recursive with `recurses` + `terminates`. -/
theorem cycle_requires_measure
    (isMutual hasDecreases hasRecTerm : Bool)
    (hSat : measure_required_satisfied true isMutual hasDecreases hasRecTerm = ok true) :
    hasDecreases = true ∨ (isMutual = false ∧ hasRecTerm = true) := by
  unfold measure_required_satisfied at hSat
  cases isMutual <;> cases hasDecreases <;> cases hasRecTerm <;>
    (try (left; rfl)) <;>
    (try (right; exact ⟨rfl, rfl⟩)) <;>
    (simp at hSat)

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

private theorem u32_cast_usize_val (x : Std.U32) (y : Std.Usize)
    (hCast : lift (UScalar.cast .Usize x) = ok y) :
    y.val = x.val := by
  have hNumBits : 32 ≤ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalarTy.numBits, hBits]
  simp only [lift] at hCast
  have hEq := ok_val_inj hCast
  subst hEq
  change (x.bv.setWidth UScalarTy.Usize.numBits).toNat = x.bv.toNat
  rw [BitVec.toNat_setWidth]
  have hLt : x.bv.toNat < 2 ^ 32 := x.bv.isLt
  have hPow : 2 ^ 32 ≤ 2 ^ UScalarTy.Usize.numBits := Nat.pow_le_pow_right (by omega) hNumBits
  exact Nat.mod_eq_of_lt (Nat.lt_of_lt_of_le hLt hPow)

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

private theorem verify_scc_edge_range_loop_sound
    (targets scc_of : Slice Std.U32) (srcScc : Std.U32) (endIdx : Std.Usize) :
    ∀ (k : Nat) (idx : Std.Usize),
      endIdx.val - idx.val = k →
      verify_scc_edge_range_loop targets scc_of srcScc endIdx idx = ok true →
      ∀ (e : Nat), idx.val ≤ e → e < endIdx.val →
        ∃ (hE : e < targets.val.length) (hT : (targets.val[e]'hE).val < scc_of.val.length),
          (scc_of.val[(targets.val[e]'hE).val]'hT).val ≤ srcScc.val := by
  intro k
  induction k with
  | zero =>
    intro idx hK _ e hGe hLt
    omega
  | succ k ih =>
    intro idx hK hLoop e hGe hLt
    unfold verify_scc_edge_range_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold verify_scc_edge_range_loop.body at hBody
    have hIdxLt : idx < endIdx := by
      rw [UScalar.lt_equiv]
      omega
    simp only [hIdxLt, ↓reduceIte] at hBody
    rcases slice_get_cases targets idx with ⟨hInT, hGetT⟩ | ⟨_, hGetT⟩
    · rw [hGetT, bind_ok] at hBody
      dsimp only at hBody
      obtain ⟨targetIdx, hCast, hBody⟩ := rustm_bind_eq_ok hBody
      have hTargetVal := u32_cast_usize_val (targets.val[idx.val]'hInT) targetIdx hCast
      rcases slice_get_cases scc_of targetIdx with ⟨hInS, hGetS⟩ | ⟨_, hGetS⟩
      · rw [hGetS, bind_ok] at hBody
        dsimp only at hBody
        by_cases hGeScc : srcScc >= scc_of.val[targetIdx.val]'hInS
        · simp only [hGeScc, ↓reduceIte] at hBody
          obtain ⟨idx1, hAdd, hBody⟩ := rustm_bind_eq_ok hBody
          have hCf : cf = ControlFlow.cont idx1 := (ok_val_inj hBody).symm
          subst hCf
          dsimp only at hCont
          have hIdxLtMax : idx.val < Usize.max := by
            have hPow := usize_max_eq_pow
            have hEndLt : endIdx.val < 2 ^ UScalarTy.Usize.numBits := endIdx.bv.isLt
            omega
          have hIdx1Val := usize_saturating_add_one_val idx idx1 hIdxLtMax hAdd
          by_cases hEqE : e = idx.val
          · subst hEqE
            have hT : (targets.val[idx.val]'hInT).val < scc_of.val.length := by omega
            refine ⟨hInT, hT, ?_⟩
            have hLe : scc_of.val[targetIdx.val]'hInS ≤ srcScc := hGeScc
            rw [UScalar.le_equiv] at hLe
            have hIdxEq : (targets.val[idx.val]'hInT).val = targetIdx.val := hTargetVal.symm
            simpa [hIdxEq] using hLe
          · exact ih idx1 (by omega) hCont e (by omega) hLt
        · simp only [hGeScc, ↓reduceIte] at hBody
          have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
          subst hCf
          dsimp only at hCont
          cases ok_val_inj hCont
      · rw [hGetS, bind_ok] at hBody
        dsimp only at hBody
        have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
        subst hCf
        dsimp only at hCont
        cases ok_val_inj hCont
    · rw [hGetT, bind_ok] at hBody
      dsimp only at hBody
      have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
      subst hCf
      dsimp only at hCont
      cases ok_val_inj hCont

private theorem verify_scc_topological_order_loop_sound
    (starts targets scc_of : Slice Std.U32) (targetsLen : Std.Usize) :
    ∀ (k : Nat) (node : Std.Usize),
      scc_of.val.length - node.val = k →
      verify_scc_topological_order_loop node starts targets scc_of targetsLen = ok true →
      ∀ (u v : Nat), node.val ≤ u → (hU : u < scc_of.val.length) →
        CsrEdge starts targets u v →
        ∃ (hV : v < scc_of.val.length),
          (scc_of.val[v]'hV).val ≤ (scc_of.val[u]'hU).val := by
  intro k
  induction k with
  | zero =>
    intro node hK _ u _ hGe hLt _
    omega
  | succ k ih =>
    intro node hK hLoop u v hGe hLt hEdge
    unfold verify_scc_topological_order_loop at hLoop
    rw [loop] at hLoop
    obtain ⟨cf, hBody, hCont⟩ := rustm_bind_eq_ok hLoop
    unfold verify_scc_topological_order_loop.body at hBody
    rcases slice_get_cases scc_of node with ⟨hInN, hGetN⟩ | ⟨hOutN, _⟩
    · rw [hGetN, bind_ok] at hBody
      dsimp only at hBody
      rcases slice_get_cases starts node with ⟨hInS0, hGetS0⟩ | ⟨_, hGetS0⟩
      · rw [hGetS0, bind_ok] at hBody
        obtain ⟨nextNode, hAddN, hBody⟩ := rustm_bind_eq_ok hBody
        have hNodeLtMax : node.val < Usize.max := by
          have hLenLe : scc_of.val.length ≤ Usize.max := scc_of.property
          omega
        have hNextVal := usize_saturating_add_one_val node nextNode hNodeLtMax hAddN
        rcases slice_get_cases starts nextNode with ⟨hInS1, hGetS1⟩ | ⟨_, hGetS1⟩
        · rw [hGetS1, bind_ok] at hBody
          dsimp only at hBody
          obtain ⟨startIdx, hCastS, hBody⟩ := rustm_bind_eq_ok hBody
          obtain ⟨endIdx, hCastE, hBody⟩ := rustm_bind_eq_ok hBody
          have hStartVal := u32_cast_usize_val (starts.val[node.val]'hInS0) startIdx hCastS
          have hEndVal := u32_cast_usize_val (starts.val[nextNode.val]'hInS1) endIdx hCastE
          by_cases hBounds : ((startIdx <= endIdx) && (endIdx <= targetsLen)) = true
          · simp only [hBounds, ↓reduceIte] at hBody
            obtain ⟨b, hRangeOk, hBody⟩ := rustm_bind_eq_ok hBody
            cases b with
            | false =>
              simp only [Bool.false_eq_true, ↓reduceIte] at hBody
              have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
              subst hCf
              dsimp only at hCont
              cases ok_val_inj hCont
            | true =>
              simp only [↓reduceIte] at hBody
              have hCf : cf = ControlFlow.cont nextNode := (ok_val_inj hBody).symm
              subst hCf
              dsimp only at hCont
              by_cases hEqU : u = node.val
              · subst hEqU
                rcases hEdge with ⟨hU, hU1, e, hE, hGeE, hLtE, hTv⟩
                have hStartEq : startIdx.val = (starts.val[node.val]'hU).val := hStartVal
                have hEndEq : endIdx.val = (starts.val[node.val + 1]'hU1).val := by
                  simpa [hNextVal] using hEndVal
                have ⟨hE', hT', hSccLe⟩ :=
                  verify_scc_edge_range_loop_sound targets scc_of
                    (scc_of.val[node.val]'hInN) endIdx (endIdx.val - startIdx.val)
                    startIdx rfl hRangeOk e (by omega) (by omega)
                have hV : v < scc_of.val.length := by simpa [hTv] using hT'
                refine ⟨hV, ?_⟩
                simpa [hTv] using hSccLe
              · exact ih nextNode (by omega) hCont u v (by omega) hLt hEdge
          · simp only [hBounds] at hBody
            have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
            subst hCf
            dsimp only at hCont
            cases ok_val_inj hCont
        · rw [hGetS1, bind_ok] at hBody
          dsimp only at hBody
          have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
          subst hCf
          dsimp only at hCont
          cases ok_val_inj hCont
      · rw [hGetS0, bind_ok] at hBody
        obtain ⟨nextNode, _, hBody⟩ := rustm_bind_eq_ok hBody
        obtain ⟨_, _, hBody⟩ := rustm_bind_eq_ok hBody
        dsimp only at hBody
        have hCf : cf = ControlFlow.done false := (ok_val_inj hBody).symm
        subst hCf
        dsimp only at hCont
        cases ok_val_inj hCont
    · omega

/-- **Theorem 16 (`verify_scc_order_sound`)**:
    Whenever `verify_scc_topological_order starts targets scc_of = ok true`,
    every directed edge `u → v` from a node `u < scc_of.val.length` targets a
    valid node `v < scc_of.val.length` with `scc_of[v] ≤ scc_of[u]`. -/
theorem verify_scc_order_sound
    (starts targets scc_of : Slice Std.U32)
    (hVer : verify_scc_topological_order starts targets scc_of = ok true)
    (u v : Nat) (hU : u < scc_of.val.length) (hEdge : CsrEdge starts targets u v) :
    ∃ (hV : v < scc_of.val.length),
      (scc_of.val[v]'hV).val ≤ (scc_of.val[u]'hU).val := by
  unfold verify_scc_topological_order at hVer
  obtain ⟨targetsLen, _, hLoop⟩ := rustm_bind_eq_ok hVer
  have h0 : (0#usize : Std.Usize).val = 0 := by decide
  exact verify_scc_topological_order_loop_sound starts targets scc_of targetsLen
    (scc_of.val.length - (0#usize : Std.Usize).val) 0#usize rfl hLoop u v (by omega) hU hEdge

private theorem verify_scc_path_monotone
    (starts targets scc_of : Slice Std.U32)
    (hVer : verify_scc_topological_order starts targets scc_of = ok true)
    {u v : Nat} (hPath : CsrPath starts targets u v)
    (hU : u < scc_of.val.length) :
    ∃ (hV : v < scc_of.val.length),
      (scc_of.val[v]'hV).val ≤ (scc_of.val[u]'hU).val := by
  induction hPath with
  | refl x => exact ⟨hU, Nat.le_refl _⟩
  | step hEdge hRest ih =>
    obtain ⟨hW, hLe1⟩ := verify_scc_order_sound starts targets scc_of hVer _ _ hU hEdge
    obtain ⟨hV, hLe2⟩ := ih hW
    exact ⟨hV, Nat.le_trans hLe2 hLe1⟩

/-- **Theorem 17 (`verify_scc_cycle_same_scc`)**:
    In any call graph validated by `verify_scc_topological_order`, any two
    mutually reachable nodes `u →* v` and `v →* u` (i.e., on any directed cycle)
    MUST have identical SCC indices `scc_of[u] = scc_of[v]`, proving no cycle
    can cross SCC boundaries or bypass mutual-recursion detection. -/
theorem verify_scc_cycle_same_scc
    (starts targets scc_of : Slice Std.U32)
    (hVer : verify_scc_topological_order starts targets scc_of = ok true)
    (u v : Nat) (hU : u < scc_of.val.length) (hV : v < scc_of.val.length)
    (hUV : CsrPath starts targets u v) (hVU : CsrPath starts targets v u) :
    (scc_of.val[u]'hU).val = (scc_of.val[v]'hV).val := by
  obtain ⟨_, hLe1⟩ := verify_scc_path_monotone starts targets scc_of hVer hUV hU
  obtain ⟨_, hLe2⟩ := verify_scc_path_monotone starts targets scc_of hVer hVU hV
  omega

/-- **Theorem 18 (`crash_state_is_clean_iff`)**:
    `crash_state_is_clean` succeeds if and only if zero tracked dirty paths remain
    and no unknown dirty write is present. -/
theorem crash_state_is_clean_iff
    (known_dirty : Std.Usize) (unknown_dirty : Bool) :
    crash_state_is_clean known_dirty unknown_dirty =
      ok (decide (known_dirty.val = 0) && !unknown_dirty) := by
  unfold crash_state_is_clean
  have hEq : decide (known_dirty = 0#usize) = decide (known_dirty.val = 0) := by
    apply Bool.eq_iff_iff.mpr
    simp only [decide_eq_true_eq]
    constructor
    · intro h; subst h; rfl
    · intro h; cases known_dirty; congr; exact BitVec.eq_of_toNat_eq h
  cases unknown_dirty <;> simp [hEq]

/-- **Theorem 19 (`crash_join_unknown_dirty_sound`)**:
    Joining two reachable crash states preserves `unknown_dirty` from either branch. -/
theorem crash_join_unknown_dirty_sound (a b : Bool) :
    crash_join_unknown_dirty a b = ok (a || b) := by
  cases a <;> cases b <;> rfl

/-- **Theorem 20 (`crash_short_circuit_unknown_dirty_sound`)**:
    Short-circuit `&&`/`||` join preserves any `unknown_dirty` write from either
    a reachable short-circuit path or a reachable RHS fallthrough path. -/
theorem crash_short_circuit_unknown_dirty_sound
    (short_reachable short_unknown rhs_reachable rhs_unknown : Bool) :
    crash_short_circuit_unknown_dirty short_reachable short_unknown rhs_reachable rhs_unknown =
      ok ((short_reachable && short_unknown) || (rhs_reachable && rhs_unknown)) := by
  cases short_reachable <;> cases short_unknown <;> cases rhs_reachable <;> cases rhs_unknown <;> rfl

/-- **Theorem 21 (`crash_sync_discharges_path_sound`)**:
    `fs.sync` discharges a pending dirty write if and only if sync succeeded (`.Ok`)
    AND no subsequent write occurred after the sync. -/
theorem crash_sync_discharges_path_sound
    (sync_succeeded written_after_sync : Bool) :
    crash_sync_discharges_path sync_succeeded written_after_sync =
      ok (sync_succeeded && !written_after_sync) := by
  cases sync_succeeded <;> cases written_after_sync <;> rfl

/-- **Theorem 22 (`crash_return_durable_ok_sound`)**:
    On every return kind (including `.Err` after unattempted dirty writes),
    `crash_return_durable_ok` accepts if and only if the crash state has zero
    unexcused dirty paths and no unknown dirty writes. -/
theorem crash_return_durable_ok_sound
    (ret_kind : CrashReturnKind) (known_dirty : Std.Usize) (unknown_dirty : Bool) :
    crash_return_durable_ok ret_kind known_dirty unknown_dirty =
      ok (decide (known_dirty.val = 0) && !unknown_dirty) := by
  cases ret_kind <;>
    (unfold crash_return_durable_ok; exact crash_state_is_clean_iff known_dirty unknown_dirty)

/-- **Theorem 23 (`crash_summary_may_dirty_unknown_sound`)**:
    Interprocedural summary composition marks `unknown_dirty` whenever either the
    callee summary reports an unknown dirty path or the callee is an opaque/recursive
    `FileSystemWrite` function. -/
theorem crash_summary_may_dirty_unknown_sound
    (callee_may_dirty_unknown callee_is_opaque : Bool) :
    crash_summary_may_dirty_unknown callee_may_dirty_unknown callee_is_opaque =
      ok (callee_may_dirty_unknown || callee_is_opaque) := by
  cases callee_may_dirty_unknown <;> cases callee_is_opaque <;> rfl

/-- **Theorem 24 (`bounded_paths_push_truncates_iff`)**:
    Pushing onto a bounded symbolic-path buffer truncates if and only if
    `cap.val ≤ len.val`. -/
theorem bounded_paths_push_truncates_iff (len cap : Std.Usize) :
    bounded_paths_push_truncates len cap = ok true ↔ cap.val ≤ len.val := by
  unfold bounded_paths_push_truncates
  constructor
  · intro hOk
    have hGe : len >= cap := of_decide_eq_true (ok_val_inj hOk)
    have hLe : cap ≤ len := hGe
    rw [UScalar.le_equiv] at hLe
    exact hLe
  · intro hLe
    have hGe : cap ≤ len := (UScalar.le_equiv cap len).mpr hLe
    simp [ge_iff_le, hGe]

/-- **Theorem 25 (`bounded_paths_merge_truncated_sound`)**:
    Merging two symbolic-path truncation flags is monotone (`a || b`). -/
theorem bounded_paths_merge_truncated_sound (a b : Bool) :
    bounded_paths_merge_truncated a b = ok (a || b) := by
  cases a <;> cases b <;> rfl

/-- **Theorem 26 (`bounded_paths_is_complete_iff`)**:
    Symbolic-path exploration is complete if and only if `truncated = false`. -/
theorem bounded_paths_is_complete_iff (truncated : Bool) :
    bounded_paths_is_complete truncated = ok true ↔ truncated = false := by
  cases truncated <;> simp [bounded_paths_is_complete]

/-- **Theorem 27 (`counterexample_is_valid_sound`)**:
    A counterexample model is accepted if and only if the negated goal is non-empty,
    every negated-goal fact holds, and no environment assumption is violated. -/
theorem counterexample_is_valid_sound
    (negated_goal_nonempty all_negated_goal_true any_env_violated : Bool) :
    counterexample_is_valid negated_goal_nonempty all_negated_goal_true any_env_violated =
      ok (negated_goal_nonempty && all_negated_goal_true && !any_env_violated) := by
  cases negated_goal_nonempty <;> cases all_negated_goal_true <;> cases any_env_violated <;> rfl

/-- **Theorem 28 (`equal_allows_field_congruence_sound`)**:
    EUF field congruence on `==` is permitted if and only if the type is not
    floating-point, does not have a custom `Equal` impl, and all fields have
    structural equality. -/
theorem equal_allows_field_congruence_sound
    (is_float is_custom_impl all_fields_structural : Bool) :
    equal_allows_field_congruence is_float is_custom_impl all_fields_structural =
      ok (!is_float && !is_custom_impl && all_fields_structural) := by
  cases is_float <;> cases is_custom_impl <;> cases all_fields_structural <;> rfl

/-- **Theorem 29 (`scc_requires_tracking_sound`)**:
    Any cyclic SCC (including a size-1 self-loop) containing at least one
    `lemma`, at least one function with `ensures`, or at least one function with
    `recurses`/`decreases`/`terminates` is tracked by `scc_requires_tracking`,
    preventing circular proofs of `ensures (false)` and ensuring declared
    termination measures are enforced across mutual cycles. -/
theorem scc_requires_tracking_sound
    (scc_size : Std.Usize) (has_self_loop has_lemma has_ensures has_recurses : Bool) :
    scc_requires_tracking scc_size has_self_loop has_lemma has_ensures has_recurses = ok true ↔
      (1 < scc_size.val ∨ (scc_size.val = 1 ∧ has_self_loop = true)) ∧
      ((has_lemma = true ∨ has_ensures = true) ∨ has_recurses = true) := by
  unfold scc_requires_tracking is_cyclic_scc
  simp only [bind_ok]
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  have hGt : decide (scc_size > 1#usize) = decide (1 < scc_size.val) := by
    apply Bool.eq_iff_iff.mpr
    simp only [decide_eq_true_eq, gt_iff_lt, UScalar.lt_equiv, h1]
  have hEq : decide (scc_size = 1#usize) = decide (scc_size.val = 1) := by
    apply Bool.eq_iff_iff.mpr
    simp only [decide_eq_true_eq]
    constructor
    · intro h; subst h; exact h1
    · intro h; cases scc_size; congr; exact BitVec.eq_of_toNat_eq (h.trans h1.symm)
  constructor
  · intro hOk
    have hBool := ok_val_inj hOk
    simp only [Bool.and_eq_true, Bool.or_eq_true, hGt, hEq, decide_eq_true_eq] at hBool
    exact hBool
  · intro hProp
    congr 1
    simp only [Bool.and_eq_true, Bool.or_eq_true, hGt, hEq, decide_eq_true_eq]
    exact hProp

/-- **Theorem 30 (`span_elision_safe_sound`)**:
    Span check elision (`safe_divs`, `no_overflow`, `unchecked_at`) is permitted
    if and only if the check was proved on at least one reachable path and never
    unproved on any reachable path. -/
theorem span_elision_safe_sound
    (proved_on_some_path unproved_on_some_path : Bool) :
    span_elision_safe proved_on_some_path unproved_on_some_path =
      ok (proved_on_some_path && !unproved_on_some_path) := by
  cases proved_on_some_path <;> cases unproved_on_some_path <;> rfl

/-- **Theorem 31 (`crash_mark_dirty_clears_pending_sync`)**:
    Any filesystem write clears `has_pending_syncs` (conservative aliasing),
    sets `ever_dirty = true`, and preserves `has_dirty_closure` and `unknown_dirty`. -/
theorem crash_mark_dirty_clears_pending_sync (flags : CrashFlags) :
    crash_mark_dirty_flags flags =
      ok {
        has_pending_syncs := false,
        ever_dirty := true,
        has_dirty_closure := flags.has_dirty_closure,
        unknown_dirty := flags.unknown_dirty
      } := by
  cases flags
  rfl

/-- **Theorem 32 (`crash_join_flags_monotone`)**:
    Joining two reachable `CrashFlags` states intersects `has_pending_syncs`
    and unions `ever_dirty`, `has_dirty_closure`, and `unknown_dirty`. -/
theorem crash_join_flags_monotone (a b : CrashFlags) :
    crash_join_flags a b =
      ok {
        has_pending_syncs := a.has_pending_syncs && b.has_pending_syncs,
        ever_dirty := a.ever_dirty || b.ever_dirty,
        has_dirty_closure := a.has_dirty_closure || b.has_dirty_closure,
        unknown_dirty := a.unknown_dirty || b.unknown_dirty
      } := by
  cases a; cases b
  rfl

/-- **Theorem 33 (`crash_lambda_taints_closure_sound`)**:
    Creating a lambda taints `has_dirty_closure` if and only if its body ever
    performed a write or created/captured a dirty closure. -/
theorem crash_lambda_taints_closure_sound
    (body_ever_dirty body_has_dirty_closure : Bool) :
    crash_lambda_taints_closure body_ever_dirty body_has_dirty_closure =
      ok (body_ever_dirty || body_has_dirty_closure) := by
  cases body_ever_dirty <;> cases body_has_dirty_closure <;> rfl

/-- **Theorem 34 (`crash_call_marks_unknown_dirty_sound`)**:
    A call marks `unknown_dirty` via closure taint if and only if a dirty closure
    is live along the path AND the call passes or invokes a closure. -/
theorem crash_call_marks_unknown_dirty_sound
    (has_dirty_closure passes_or_invokes_closure : Bool) :
    crash_call_marks_unknown_dirty has_dirty_closure passes_or_invokes_closure =
      ok (has_dirty_closure && passes_or_invokes_closure) := by
  cases has_dirty_closure <;> cases passes_or_invokes_closure <;> rfl

/-- **Theorem 35 (`crash_summary_err_is_dirty_sound`)**:
    A callee's final dirty paths are included in `may_dirty_on_err` if and only if
    the return value is not the fresh write result itself AND final dirty paths exist. -/
theorem crash_summary_err_is_dirty_sound
    (is_fresh_write_ret final_has_dirty : Bool) :
    crash_summary_err_is_dirty is_fresh_write_ret final_has_dirty =
      ok (!is_fresh_write_ret && final_has_dirty) := by
  cases is_fresh_write_ret <;> cases final_has_dirty <;> rfl

/-- **Theorem 36 (`crash_write_atomic_records_pending_sync_sound`)**:
    `core/fs.writeAtomic` records a pending sync if and only if `path.parent()`
    is proved `.Some(_)`. -/
theorem crash_write_atomic_records_pending_sync_sound (parent_is_some : Bool) :
    crash_write_atomic_records_pending_sync parent_is_some = ok parent_is_some := by
  rfl

/-- **Theorem 37 (`can_unfold_pure_callee_sound`)**:
    A pure callee body may be unfolded if and only if it is in an eligible module,
    is pure or allocator-only, may terminate, and is not in an unmeasured cycle. -/
theorem can_unfold_pure_callee_sound
    (is_same_module is_pure_or_alloc may_not_terminate is_unmeasured_cycle : Bool) :
    can_unfold_pure_callee is_same_module is_pure_or_alloc may_not_terminate is_unmeasured_cycle =
      ok (is_same_module && is_pure_or_alloc && !may_not_terminate && !is_unmeasured_cycle) := by
  cases is_same_module <;> cases is_pure_or_alloc <;>
    cases may_not_terminate <;> cases is_unmeasured_cycle <;> rfl

/-- **Theorem 38 (`can_assume_callee_ensures_sound`)**:
    A callee's `ensures` clauses may be assumed if and only if the callee has a
    checked body or is a trusted stdlib contract, is not in an unmeasured cycle,
    and is not an unchecked same-cycle call. -/
theorem can_assume_callee_ensures_sound
    (has_body is_trusted_stdlib in_unmeasured_cycle in_same_cycle : Bool) :
    can_assume_callee_ensures has_body is_trusted_stdlib in_unmeasured_cycle in_same_cycle =
      ok ((has_body || is_trusted_stdlib) && !in_unmeasured_cycle && !in_same_cycle) := by
  cases has_body <;> cases is_trusted_stdlib <;>
    cases in_unmeasured_cycle <;> cases in_same_cycle <;> rfl

/-- **Theorem 39 (`can_assume_callee_transitions_sound`)**:
    A callee's struct `transition` clauses may be assumed if and only if the callee
    has a checked body, is not in an unmeasured cycle, and is not in the same cycle. -/
theorem can_assume_callee_transitions_sound
    (has_body in_unmeasured_cycle in_same_cycle : Bool) :
    can_assume_callee_transitions has_body in_unmeasured_cycle in_same_cycle =
      ok (has_body && !in_unmeasured_cycle && !in_same_cycle) := by
  cases has_body <;> cases in_unmeasured_cycle <;> cases in_same_cycle <;> rfl

/-- **Theorem 40 (`scc_member_is_unmeasured_sound`)**:
    An SCC is classified as unmeasured if and only if it is cyclic AND either
    contains an unverified intra-SCC edge or has a member lacking a termination measure. -/
theorem scc_member_is_unmeasured_sound
    (is_cyclic has_unverified_intra any_member_lacks_measure : Bool) :
    scc_member_is_unmeasured is_cyclic has_unverified_intra any_member_lacks_measure =
      ok (is_cyclic && (has_unverified_intra || any_member_lacks_measure)) := by
  cases is_cyclic <;> cases has_unverified_intra <;> cases any_member_lacks_measure <;> rfl

/-- **Theorem 41 (`contract_edge_is_unverified_sound`)**:
    A contract call edge is unverified if and only if the callee differs from the caller. -/
theorem contract_edge_is_unverified_sound (caller_eq_callee : Bool) :
    contract_edge_is_unverified caller_eq_callee = ok (!caller_eq_callee) := by
  cases caller_eq_callee <;> rfl

/-- **Theorem 42 (`struct_has_structural_eq_sound`)**:
    A struct has structural equality if and only if its `Equal` impl is derived,
    it has no ghost fields, and all fields have structural equality. -/
theorem struct_has_structural_eq_sound
    (is_derived_equal any_ghost_field all_fields_structural_eq : Bool) :
    struct_has_structural_eq is_derived_equal any_ghost_field all_fields_structural_eq =
      ok (is_derived_equal && !any_ghost_field && all_fields_structural_eq) := by
  cases is_derived_equal <;> cases any_ghost_field <;> cases all_fields_structural_eq <;> rfl

/-- **Theorem 43 (`call_trait_is_trap_free_sound`)**:
    A trait call expression is guaranteed trap-free if and only if it is an `Equal`
    call on a receiver with structural equality and all arguments are trap-free. -/
theorem call_trait_is_trap_free_sound
    (is_equal_trait receiver_structural_eq all_args_trap_free : Bool) :
    call_trait_is_trap_free is_equal_trait receiver_structural_eq all_args_trap_free =
      ok (is_equal_trait && receiver_structural_eq && all_args_trap_free) := by
  cases is_equal_trait <;> cases receiver_structural_eq <;> cases all_args_trap_free <;> rfl

end BuriKernel.Verification.VerifyCore
