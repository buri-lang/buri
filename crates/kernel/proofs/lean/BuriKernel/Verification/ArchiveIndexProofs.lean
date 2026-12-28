import BuriKernel.Verification.ArchiveIndexSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's BAM2 CSR Archive-Index Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.archive_index.*`), which is called directly by
`cli/src/build/members.rs`:

1. `bucket_of_in_bounds`: for every `buckets > 0` (in particular every
   power-of-two `buckets > 0`), `bucket_of hash buckets` succeeds and returns
   an index strictly `< buckets`.
2. `verify_csr_heads_sound`: `verify_csr_heads heads edgeCount = ok true`
   implies `ValidCsrHeads heads.val edgeCount.val` (non-empty, `heads[0] = 0`,
   monotonically non-decreasing, and `heads[last] ≤ edgeCount`).
3. `checked_bam2_span_in_bounds`: `checked_bam2_span offset count elemSize
   totalLen = ok (some (startPos, endPos))` implies `startPos = offset`,
   `endPos = offset + count * elemSize`, and `startPos ≤ endPos ≤ totalLen`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.archive_index
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.ArchiveIndex

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem option_try_branch_some {α : Type _} (x : α) :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (some x) =
      ok (core.ops.control_flow.ControlFlow.Continue x) := rfl

private theorem option_try_branch_none {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (none : Option α) =
      ok (core.ops.control_flow.ControlFlow.Break (none : Option core.convert.Infallible)) := rfl

private theorem option_from_residual {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual α
      (none : Option core.convert.Infallible) = ok (none : Option α) := rfl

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

private theorem bitvec_and_le_right {w : Nat} (a b : BitVec w) :
    (a &&& b).toNat ≤ b.toNat := by
  have h : (a &&& b).toNat = a.toNat &&& b.toNat := BitVec.toNat_and a b
  rw [h]
  exact Nat.and_le_right

private theorem usize_shr_one (b : Std.Usize) :
    (b >>> 1#i32) = ok (⟨b.bv >>> (1#i32 : Std.I32).toNat⟩ : Std.Usize) := by
  change UScalar.shiftRight_IScalar b 1#i32 = ok ⟨b.bv >>> (1#i32).toNat⟩
  unfold UScalar.shiftRight_IScalar UScalar.shiftRight
  have hLtNat : 1 < System.Platform.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;> simp [hBits]
  simp [hLtNat, BitVec.ushiftRight_eq]

private theorem bucket_of_loop_terminates :
    ∀ (n : Nat) (b : Std.Usize) (bits : Std.U32),
      b.val = n →
      ∃ out : Std.U32, bucket_of_loop b bits = ok out := by
  intro n
  induction n using Nat.strong_induction_on with
  | h n ih =>
    intro b bits hVal
    unfold bucket_of_loop
    rw [loop]
    by_cases hGt : b > 1#usize
    · have hGtVal : 1 < b.val := by
        have h1 : (1#usize : Std.Usize).val = 1 := by decide
        have hLt : (1#usize : Std.Usize) < b := hGt
        rw [UScalar.lt_equiv, h1] at hLt
        exact hLt
      set b1 : Std.Usize := ⟨b.bv >>> (1#i32 : Std.I32).toNat⟩
      have hBody : bucket_of_loop.body b bits = ok (ControlFlow.cont (b1, UScalar.wrapping_add bits 1#u32)) := by
        unfold bucket_of_loop.body
        simp only [hGt, ↓reduceIte]
        rw [usize_shr_one b, bind_ok]
        unfold core.num.U32.wrapping_add rust_primitives.arithmetic.wrapping_add_u32
        rw [bind_ok]
        rfl
      dsimp only
      rw [hBody, bind_ok]
      have hB1Val : b1.val = b.val / 2 := by
        change (b.bv >>> (1#i32 : Std.I32).toNat).toNat = b.bv.toNat / 2
        rw [BitVec.toNat_ushiftRight]
        have h1 : (1#i32 : Std.I32).toNat = 1 := by decide
        rw [h1]
        simp [Nat.shiftRight_eq_div_pow]
      have hDec : b1.val < n := by omega
      exact ih b1.val hDec b1 (UScalar.wrapping_add bits 1#u32) rfl
    · have hBody : bucket_of_loop.body b bits = ok (ControlFlow.done bits) := by
        unfold bucket_of_loop.body
        simp only [hGt, ↓reduceIte]
      dsimp only
      rw [hBody, bind_ok]
      exact ⟨bits, rfl⟩

/-- **Bucket Bounds Theorem**: for any `buckets > 0` (including every
    power-of-two bucket count), `bucket_of hash buckets` succeeds and returns
    an index strictly less than `buckets`. -/
theorem bucket_of_in_bounds (hash : Std.U64) (buckets : Std.Usize)
    (hPos : 0 < buckets.val) :
    ∃ idx : Std.Usize, bucket_of hash buckets = ok idx ∧ idx.val < buckets.val := by
  unfold bucket_of
  unfold core.num.Usize.wrapping_sub rust_primitives.arithmetic.wrapping_sub_usize
  simp only [lift, bind_ok]
  by_cases hEarly : (decide (buckets ≤ 1#usize) || (buckets &&& buckets.wrapping_sub 1#usize != 0#usize)) = true
  · simp only [hEarly, ↓reduceIte]
    refine ⟨0#usize, rfl, ?_⟩
    have h0 : (0#usize : Std.Usize).val = 0 := by decide
    omega
  · simp only [hEarly, Bool.false_eq_true, ↓reduceIte]
    obtain ⟨bits, hLoop⟩ := bucket_of_loop_terminates buckets.val buckets 0#u32 rfl
    rw [hLoop, bind_ok]
    unfold core.num.U32.wrapping_sub rust_primitives.arithmetic.wrapping_sub_u32
    simp only [bind_ok]
    set shift : Std.U32 := (UScalar.wrapping_sub 64#u32 bits) &&& 63#u32
    have hShiftLt : shift.val < 64 := by
      have hAnd := bitvec_and_le_right (UScalar.wrapping_sub 64#u32 bits).bv (63#u32 : Std.U32).bv
      have h63 : (63#u32 : Std.U32).bv.toNat = 63 := by decide
      change shift.bv.toNat < 64
      have hEq : shift.bv = (UScalar.wrapping_sub 64#u32 bits).bv &&& (63#u32 : Std.U32).bv := rfl
      rw [hEq]
      omega
    have hShr : ∃ shifted : Std.U64, (hash >>> shift) = ok shifted := by
      refine ⟨UScalar.mk (hash.bv >>> shift.val), ?_⟩
      change UScalar.shiftRight hash shift = ok ⟨hash.bv >>> shift.val⟩
      unfold UScalar.shiftRight
      have hBits64 : UScalarTy.U64.numBits = 64 := rfl
      simp [hShiftLt, hBits64, BitVec.ushiftRight_eq]
    rcases hShr with ⟨shifted, hShrEq⟩
    have hShiftDef : (U32.wrapping_sub 64#u32 bits &&& 63#u32) = shift := rfl
    rw [hShiftDef, hShrEq, bind_ok]
    set mask : Std.Usize := UScalar.wrapping_sub buckets 1#usize
    set res : Std.Usize := UScalar.cast .Usize shifted &&& mask
    refine ⟨res, rfl, ?_⟩
    have hMaskVal : mask.val = buckets.val - 1 := by
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      have hMaskDef : mask.val = (UScalar.bv buckets - UScalar.bv (1#usize : Std.Usize)).toNat := rfl
      have hLe : UScalar.bv (1#usize : Std.Usize) ≤ UScalar.bv buckets := by
        change (1#usize : Std.Usize).val ≤ buckets.val
        omega
      rw [hMaskDef, BitVec.toNat_sub_of_le hLe]
      change buckets.val - (1#usize : Std.Usize).val = buckets.val - 1
      rw [h1]
    have hResLe : res.val ≤ mask.val := bitvec_and_le_right (UScalar.cast .Usize shifted).bv mask.bv
    omega

private theorem u32_cast_usize_val (x : Std.U32) :
    (UScalar.cast .Usize x).val = x.val := by
  unfold UScalar.cast
  change (x.bv.setWidth UScalarTy.Usize.numBits).toNat = x.bv.toNat
  rw [BitVec.toNat_setWidth]
  have hX := x.bv.isLt
  have hBits : 32 ≤ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with h | h <;> simp [UScalarTy.numBits, h]
  have hPow : 2 ^ 32 ≤ 2 ^ UScalarTy.Usize.numBits := Nat.pow_le_pow_right (by decide) hBits
  exact Nat.mod_eq_of_lt (Nat.lt_of_lt_of_le hX hPow)

private theorem verify_csr_heads_loop_sound
    (heads : Slice Std.U32) (edgeCount : Std.Usize) :
    ∀ (remaining : Nat) (idx : Std.Usize) (prev : Std.U32),
      heads.val.length - idx.val = remaining →
      1 ≤ idx.val →
      idx.val ≤ heads.val.length →
      (hPrevIn : idx.val - 1 < heads.val.length) →
      prev = heads.val[idx.val - 1]'hPrevIn →
      verify_csr_heads_loop idx heads edgeCount prev = ok true →
      (∀ k (hNext : k + 1 < heads.val.length), idx.val - 1 ≤ k →
        (heads.val[k]'(Nat.lt_of_succ_lt hNext)).val ≤ (heads.val[k + 1]'hNext).val) ∧
      (∃ hLast : heads.val.length - 1 < heads.val.length,
        (heads.val[heads.val.length - 1]'hLast).val ≤ edgeCount.val) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx prev hRem hIdxGe hIdxLe hPrevIn hPrevEq hOk
    have hIdxEq : idx.val = heads.val.length := by omega
    unfold verify_csr_heads_loop at hOk
    rw [loop] at hOk
    unfold verify_csr_heads_loop.body at hOk
    dsimp only at hOk
    rcases slice_get_cases heads idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hOk
      dsimp only at hOk
      simp only [lift, bind_ok] at hOk
      have hTrue : decide (UScalar.cast .Usize prev ≤ edgeCount) = true := ok_val_inj hOk
      have hLe : (UScalar.cast .Usize prev).val ≤ edgeCount.val := by
        simpa [UScalar.le_equiv] using of_decide_eq_true hTrue
      rw [u32_cast_usize_val] at hLe
      constructor
      · intro k hNext hKGe
        omega
      · have hLast : heads.val.length - 1 < heads.val.length := by omega
        refine ⟨hLast, ?_⟩
        have hSubEq : idx.val - 1 = heads.val.length - 1 := by omega
        have hElemEq : prev = heads.val[heads.val.length - 1]'hLast := by
          rw [hPrevEq]
          congr 1
        rw [← hElemEq]
        exact hLe
  | succ rem ih =>
    intro idx prev hRem hIdxGe hIdxLe hPrevIn hPrevEq hOk
    have hIdxLt : idx.val < heads.val.length := by omega
    unfold verify_csr_heads_loop at hOk
    rw [loop] at hOk
    dsimp only at hOk
    rcases slice_get_cases heads idx with ⟨hIn, hGet⟩ | ⟨hOut, _⟩
    · set curr : Std.U32 := heads.val[idx.val]'hIn
      by_cases hLt : curr < prev
      · have hBody : verify_csr_heads_loop.body heads edgeCount idx prev = ok (ControlFlow.done false) := by
          unfold verify_csr_heads_loop.body
          rw [hGet, bind_ok]
          dsimp only
          simp only [hLt, ↓reduceIte]
        rw [hBody, bind_ok] at hOk
        cases ok_val_inj hOk
      · have hPrevLeCurr : prev.val ≤ curr.val := by
          simp only [UScalar.lt_equiv] at hLt
          omega
        have hIdxMax : idx.val < Usize.max := by
          have hLenLe := heads.property
          omega
        set nextIdx : Std.Usize := UScalar.saturating_add idx 1#usize
        have hBody : verify_csr_heads_loop.body heads edgeCount idx prev = ok (ControlFlow.cont (nextIdx, curr)) := by
          unfold verify_csr_heads_loop.body
          rw [hGet, bind_ok]
          dsimp only
          simp only [hLt, ↓reduceIte, saturating_add_usize_eq, bind_ok]
          rfl
        rw [hBody, bind_ok] at hOk
        have hNextVal : nextIdx.val = idx.val + 1 := saturating_add_one_val idx hIdxMax
        have hNextPrevIn : nextIdx.val - 1 < heads.val.length := by omega
        have hNextPrevEq : curr = heads.val[nextIdx.val - 1]'hNextPrevIn := by
          have hSub : nextIdx.val - 1 = idx.val := by omega
          change heads.val[idx.val]'hIn = heads.val[nextIdx.val - 1]'hNextPrevIn
          congr 1
          omega
        have hRec := ih nextIdx curr (by omega) (by omega) (by omega) hNextPrevIn hNextPrevEq hOk
        rcases hRec with ⟨hMonoTail, hLastLe⟩
        refine ⟨?_, hLastLe⟩
        intro k hNext hKGe
        by_cases hKEq : k = idx.val - 1
        · subst hKEq
          have hLeft : (heads.val[idx.val - 1]'(Nat.lt_of_succ_lt hNext)).val = prev.val := by
            rw [← hPrevEq]
          have hRight : (heads.val[idx.val - 1 + 1]'hNext).val = curr.val := by
            change (heads.val[idx.val - 1 + 1]'hNext).val = (heads.val[idx.val]'hIn).val
            congr 2
            omega
          omega
        · exact hMonoTail k hNext (by omega)
    · omega

private theorem slice_first_cases {α : Type _} (slice : Slice α) :
    (∃ (hNonEmpty : 0 < slice.val.length),
      core.slice.Slice.first slice = ok (some (slice.val[0]'hNonEmpty))) ∨
    (slice.val.length = 0 ∧ core.slice.Slice.first slice = ok none) := by
  unfold core.slice.Slice.first core.slice.Slice.is_empty
    core.slice.Slice.len rust_primitives.slice.slice_length
  simp only [bind_ok]
  by_cases hEmpty : slice.val.length = 0
  · right
    have hZero : Slice.len slice = 0#usize := by
      apply UScalar.eq_of_val_eq
      change slice.val.length = (0#usize : Std.Usize).val
      have h0 : (0#usize : Std.Usize).val = 0 := by decide
      omega
    refine ⟨hEmpty, ?_⟩
    simp [hZero]
  · left
    have hNonEmpty : 0 < slice.val.length := Nat.pos_of_ne_zero hEmpty
    have hNeZero : Slice.len slice ≠ 0#usize := by
      intro hEq
      have hVal := congrArg UScalar.val hEq
      have h0 : (0#usize : Std.Usize).val = 0 := by decide
      change slice.val.length = (0#usize : Std.Usize).val at hVal
      omega
    have hGetElem : slice[0#usize]? = some (slice.val[0]'hNonEmpty) := by
      have h0 : (0#usize : Std.Usize).val = 0 := by decide
      change slice.val[(0#usize : Std.Usize).val]? = some (slice.val[0]'hNonEmpty)
      rw [h0]
      exact List.getElem?_eq_getElem hNonEmpty
    refine ⟨hNonEmpty, ?_⟩
    simp [hNeZero, rust_primitives.slice.slice_index, Slice.index_usize, hGetElem, bind_ok]

/-- **CSR Offset Table Verification Theorem**: whenever Hax-extracted
    `archive_index.verify_csr_heads` returns `ok true`, `heads` is non-empty,
    starts at `0`, is monotonically non-decreasing, and ends at or below
    `edgeCount`. -/
theorem verify_csr_heads_sound (heads : Slice Std.U32) (edgeCount : Std.Usize)
    (hOk : verify_csr_heads heads edgeCount = ok true) :
    ValidCsrHeads heads.val edgeCount.val := by
  unfold verify_csr_heads at hOk
  rcases slice_first_cases heads with ⟨hNonEmpty, hFirst⟩ | ⟨_, hFirst⟩
  · rw [hFirst, bind_ok] at hOk
    dsimp only at hOk
    set v0 : Std.U32 := heads.val[0]'hNonEmpty
    by_cases hNe : (v0 != 0#u32) = true
    · rw [hNe] at hOk
      simp only [↓reduceIte] at hOk
      cases ok_val_inj hOk
    · have hNeFalse : (v0 != 0#u32) = false := Bool.eq_false_iff.mpr hNe
      rw [hNeFalse] at hOk
      simp only [Bool.false_eq_true, ↓reduceIte] at hOk
      have hV0Eq : v0 = 0#u32 := by simpa using hNeFalse
      have hHead0Val : (heads.val[0]'hNonEmpty).val = 0 := by
        change v0.val = 0
        rw [hV0Eq]; decide
      have h1Val : (1#usize : Std.Usize).val = 1 := by decide
      have hPrevIn : (1#usize : Std.Usize).val - 1 < heads.val.length := by omega
      have hPrevEq : 0#u32 = heads.val[(1#usize : Std.Usize).val - 1]'hPrevIn := by
        have hSub : (1#usize : Std.Usize).val - 1 = 0 := by decide
        simpa [v0, hSub] using hV0Eq.symm
      have hLoop := verify_csr_heads_loop_sound heads edgeCount
        (heads.val.length - 1) 1#usize 0#u32
        (by omega) (by omega) (by omega) hPrevIn hPrevEq hOk
      rcases hLoop with ⟨hMono, _, hLast⟩
      refine ⟨hNonEmpty, hHead0Val, ?_, hLast⟩
      intro i hNext
      exact hMono i hNext (by omega)
  · rw [hFirst, bind_ok] at hOk
    cases ok_val_inj hOk

private theorem checked_mul_usize_some {x y z : Std.Usize}
    (hMul : core.num.Usize.checked_mul x y = ok (some z)) :
    z.val = x.val * y.val := by
  simp only [core.num.Usize.checked_mul, core.num.Usize.overflowing_mul,
    rust_primitives.arithmetic.overflowing_mul_usize] at hMul
  obtain ⟨⟨resVal, overflowed⟩, hOvOk, hAfterOv⟩ := rustm_bind_eq_ok hMul
  have hPairEq := ok_val_inj hOvOk
  have hResEq : resVal = (UScalar.overflowing_mul x y).1 := (Prod.mk.inj hPairEq).1.symm
  have hOvEq : overflowed = (UScalar.overflowing_mul x y).2 := (Prod.mk.inj hPairEq).2.symm
  cases overflowed with
  | true => simp at hAfterOv
  | false =>
    simp at hAfterOv
    have hZEq : z = resVal := hAfterOv.symm
    have hNoOv : (UScalar.overflowing_mul x y).2 = false := hOvEq.symm
    simp only [UScalar.overflowing_mul, BitVec.umulOverflow,
      decide_eq_false_iff_not] at hNoOv
    rw [hZEq, hResEq]
    change (x.bv * y.bv).toNat = x.bv.toNat * y.bv.toNat
    rw [BitVec.toNat_mul]
    exact Nat.mod_eq_of_lt (Nat.lt_of_not_ge hNoOv)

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

/-- **BAM2 Section Span Bounds Theorem**: whenever Hax-extracted
    `archive_index.checked_bam2_span` returns `ok (some (startPos, endPos))`,
    `startPos = offset`, `endPos = offset + count * elemSize`, and
    `startPos ≤ endPos ≤ totalLen`. -/
theorem checked_bam2_span_in_bounds
    (offset count elemSize totalLen startPos endPos : Std.Usize)
    (hOk : checked_bam2_span offset count elemSize totalLen = ok (some (startPos, endPos))) :
    Bam2SpanInBounds offset.val count.val elemSize.val totalLen.val startPos.val endPos.val := by
  unfold checked_bam2_span at hOk
  obtain ⟨o0, hMul, hAfter0⟩ := rustm_bind_eq_ok hOk
  cases o0 with
  | none =>
    simp only [option_try_branch_none, option_from_residual, bind_ok] at hAfter0
    cases ok_val_inj hAfter0
  | some byteLen =>
    simp only [option_try_branch_some, bind_ok] at hAfter0
    have hByteLenVal := checked_mul_usize_some hMul
    obtain ⟨o1, hAdd, hAfter1⟩ := rustm_bind_eq_ok hAfter0
    cases o1 with
    | none =>
      simp only [option_try_branch_none, option_from_residual, bind_ok] at hAfter1
      cases ok_val_inj hAfter1
    | some endVal =>
      simp only [option_try_branch_some, bind_ok] at hAfter1
      have hEndVal := checked_add_usize_some hAdd
      by_cases hLe : endVal <= totalLen
      · simp only [hLe, ↓reduceIte] at hAfter1
        have hPair := Option.some.inj (ok_val_inj hAfter1)
        have hStartEq : offset = startPos := (Prod.mk.inj hPair).1
        have hEndEq : endVal = endPos := (Prod.mk.inj hPair).2
        have hLeVal : endVal.val ≤ totalLen.val := by simpa [UScalar.le_equiv] using hLe
        subst hStartEq; subst hEndEq
        unfold Bam2SpanInBounds
        omega
      · simp only [hLe, ↓reduceIte] at hAfter1
        cases ok_val_inj hAfter1

end BuriKernel.Verification.ArchiveIndex
