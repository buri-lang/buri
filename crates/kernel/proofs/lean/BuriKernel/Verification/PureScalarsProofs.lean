import BuriKernel.Verification.PureScalarsSpec

/-!
# First-Principles Soundness Proofs for Buri's Runtime Scalar-Index Kernel

Every theorem below proves exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.pure_scalars.*`), shared directly with
`cli/runtime/scalars.rs` via `cli/runtime/pure_scalars.rs`:

1. `is_utf8_scalar_start_iff`: exact UTF-8 leading-byte classification (`b < 0x80 ∨ b ≥ 0xC0`).
2. `marks_count_pos_and_bucket_in_bounds`: `marks_count byte_len ≥ 1` and for any
   `at ≤ byte_len`, `stride_bucket at < marks_count byte_len`.
3. `stride_bounds_sound`: `stride_end from byte_len ≤ byte_len` and preserves `[from, from + 64]`.
4. `next_slot_in_bounds`: `next_slot slot < 4` for every `slot : usize`.
5. `index_covers_iff`, `index_covers_refl`, `index_covers_trans`: overflow-free
   interval containment is equivalent to unbounded natural interval containment,
   reflexive, and transitive.
6. `count_starts_sound`: `count_starts bytes` equals `countStartsSpec bytes.val`
   and is bounded by `bytes.val.length`.
7. `walk_scalar_offset_in_bounds`: `walk_scalar_offset bytes index` always terminates
   with an offset `≤ bytes.val.length`.
8. `partition_bucket_sound`: on any non-empty sorted checkpoint array with `marks[0] = 0`,
   `partition_bucket marks g` returns an in-bounds index `k` with `marks[k] ≤ g`
   and (when `k + 1 < marks.length`) `g < marks[k + 1]`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.pure_scalars

namespace BuriKernel.Verification.PureScalars

private theorem usize_bits_ge_32 : 32 ≤ System.Platform.numBits := by
  rcases System.Platform.numBits_eq with h | h <;> omega

private theorem usize_max_ge : 4294967295 ≤ Usize.max := by
  have hBits := usize_bits_ge_32
  have hPow : 2 ^ 32 ≤ 2 ^ System.Platform.numBits := Nat.pow_le_pow_right (by omega) hBits
  have hMax : Usize.max = 2 ^ System.Platform.numBits - 1 := by
    simp [Usize.max, Usize.numBits]
  omega

private theorem usize_numBits_pow_gt_64 : 64 < 2 ^ System.Platform.numBits := by
  have hBits := usize_bits_ge_32
  have hPow : 2 ^ 32 ≤ 2 ^ System.Platform.numBits := Nat.pow_le_pow_right (by omega) hBits
  omega

private theorem wrapping_add_usize_val (a b : Std.Usize) :
    ∃ r : Std.Usize,
      core.num.Usize.wrapping_add a b = ok r ∧
      r.val = (a.val + b.val) % 2 ^ System.Platform.numBits := by
  refine ⟨a.wrapping_add b, ?_, ?_⟩
  · simp [core.num.Usize.wrapping_add, rust_primitives.arithmetic.wrapping_add_usize]
  · change (a.bv + b.bv).toNat = (a.val + b.val) % 2 ^ System.Platform.numBits
    exact BitVec.toNat_add a.bv b.bv

private theorem wrapping_sub_usize_val (a b : Std.Usize) :
    ∃ r : Std.Usize,
      core.num.Usize.wrapping_sub a b = ok r ∧
      r.val = (2 ^ System.Platform.numBits - b.val + a.val) % 2 ^ System.Platform.numBits := by
  refine ⟨a.wrapping_sub b, ?_, ?_⟩
  · simp [core.num.Usize.wrapping_sub, rust_primitives.arithmetic.wrapping_sub_usize]
  · change (a.bv - b.bv).toNat =
      (2 ^ System.Platform.numBits - b.val + a.val) % 2 ^ System.Platform.numBits
    exact BitVec.toNat_sub a.bv b.bv

private theorem saturating_add_usize_val (a b : Std.Usize) :
    ∃ r : Std.Usize,
      core.num.Usize.saturating_add a b = ok r ∧
      r.val = min (a.val + b.val) Usize.max := by
  refine ⟨UScalar.saturating_add a b, ?_, ?_⟩
  · simp [core.num.Usize.saturating_add, rust_primitives.arithmetic.saturating_add_usize]
  · simp only [UScalar.saturating_add, UScalar.val, Usize.max, UScalar.max, Usize.numBits,
      UScalarTy.numBits, BitVec.toNat_ofNat]
    have hPos : 0 < 2 ^ System.Platform.numBits := Nat.two_pow_pos _
    rw [Nat.mod_eq_of_lt (by omega)]
    omega

private theorem saturating_sub_usize_val (a b : Std.Usize) :
    ∃ r : Std.Usize,
      core.num.Usize.saturating_sub a b = ok r ∧
      r.val = a.val - b.val := by
  refine ⟨UScalar.saturating_sub a b, ?_, ?_⟩
  · simp [core.num.Usize.saturating_sub, rust_primitives.arithmetic.saturating_sub_usize]
  · simp only [UScalar.saturating_sub, UScalar.val, UScalarTy.numBits, BitVec.toNat_ofNat]
    have hA : a.val < 2 ^ System.Platform.numBits := a.bv.isLt
    exact Nat.mod_eq_of_lt (by omega)

private theorem div_usize_val (a b : Std.Usize) (hb : b.val ≠ 0) :
    ∃ r : Std.Usize, (a / b) = ok r ∧ r.val = a.val / b.val := by
  have hBvNe : b.bv ≠ 0 := by
    intro hEq
    apply hb
    change b.bv.toNat = 0
    rw [hEq]; simp
  have hDiv : a / b = ok ⟨a.bv / b.bv⟩ := by
    simp only [HDiv.hDiv, UScalar.div, bne_iff_ne, ne_eq, hBvNe, not_false_eq_true, ↓reduceIte]
    rfl
  refine ⟨⟨a.bv / b.bv⟩, hDiv, ?_⟩
  change (a.bv / b.bv).toNat = a.val / b.val
  exact BitVec.toNat_udiv

private theorem rem_usize_val (a b : Std.Usize) (hb : b.val ≠ 0) :
    ∃ r : Std.Usize, (a % b) = ok r ∧ r.val = a.val % b.val := by
  have hRem : a % b = ok ⟨a.bv % b.bv⟩ := by
    simp only [HMod.hMod, UScalar.rem, bne_iff_ne, ne_eq, hb, not_false_eq_true, ↓reduceIte]
    rfl
  refine ⟨⟨a.bv % b.bv⟩, hRem, ?_⟩
  change (a.bv % b.bv).toNat = a.val % b.val
  exact BitVec.toNat_umod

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

/-! ## 1. UTF-8 Leading-Byte Classification -/

private theorem bv_utf8_start_iff (x : BitVec 8) :
    ((x &&& 192#8) != 128#8) = true ↔ x < 128#8 ∨ x ≥ 192#8 := by
  have hAndEq : (x &&& 192#8) = 128#8 ↔ (128 ≤ x.toNat ∧ x.toNat < 192) := by
    have hX : x.toNat < 256 := x.isLt
    have hBit7 : x.getLsbD 7 = decide (128 ≤ x.toNat) := by
      rw [BitVec.getLsbD_eq_getElem (by omega), BitVec.getElem_eq_testBit_toNat,
        Nat.testBit_eq_decide_div_mod_eq]
      exact decide_eq_decide.mpr (by omega)
    have hBit6 : x.getLsbD 6 = decide ((x.toNat / 64) % 2 = 1) := by
      rw [BitVec.getLsbD_eq_getElem (by omega), BitVec.getElem_eq_testBit_toNat,
        Nat.testBit_eq_decide_div_mod_eq]
    constructor
    · intro hEq
      have h7 := congrArg (fun b => b.getLsbD 7) hEq
      have h6 := congrArg (fun b => b.getLsbD 6) hEq
      simp only [BitVec.getLsbD_and, hBit7, hBit6] at h7 h6
      have h192_7 : (192#8 : BitVec 8).getLsbD 7 = true := by decide
      have h192_6 : (192#8 : BitVec 8).getLsbD 6 = true := by decide
      have h128_7 : (128#8 : BitVec 8).getLsbD 7 = true := by decide
      have h128_6 : (128#8 : BitVec 8).getLsbD 6 = false := by decide
      rw [h192_7, h128_7] at h7; rw [h192_6, h128_6] at h6
      simp only [Bool.and_true, decide_eq_true_eq, decide_eq_false_iff_not] at h7 h6
      omega
    · rintro ⟨hLo, hHi⟩
      apply BitVec.eq_of_getLsbD_eq
      intro i hi
      simp only [BitVec.getLsbD_and]
      have hCases : i = 0 ∨ i = 1 ∨ i = 2 ∨ i = 3 ∨ i = 4 ∨ i = 5 ∨ i = 6 ∨ i = 7 := by omega
      rcases hCases with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl
      · simp
      · simp
      · simp
      · simp
      · simp
      · simp
      · rw [hBit6]; have hDiv : (x.toNat / 64) % 2 = 0 := by omega
        simp [hDiv]
      · rw [hBit7]; simp [hLo]
  have hLtIff : (x < 128#8 ∨ x ≥ 192#8) ↔ ¬ (128 ≤ x.toNat ∧ x.toNat < 192) := by
    simp only [BitVec.lt_def, BitVec.le_def, BitVec.toNat_ofNat]
    omega
  rw [bne_iff_ne, ne_eq, hAndEq, hLtIff]

/-- **UTF-8 Scalar-Start Soundness**: `pure_scalars::is_utf8_scalar_start` returns
    `ok true` if and only if `b < 0x80 ∨ b ≥ 0xC0`. -/
theorem is_utf8_scalar_start_iff (b : Std.U8) :
    is_utf8_scalar_start b = ok true ↔ isUtf8ScalarStartSpec b.val := by
  unfold is_utf8_scalar_start isUtf8ScalarStartSpec
  simp only [lift, bind_ok]
  have hEq : ((b &&& 192#u8) != 128#u8) = ((b.bv &&& 192#8) != 128#8) := by
    cases b; rfl
  have hBvIff : (b.bv < 128#8 ∨ b.bv ≥ 192#8) ↔ (b.val < 128 ∨ b.val ≥ 192) := by
    simp only [BitVec.lt_def, BitVec.le_def, BitVec.toNat_ofNat]
    rfl
  constructor
  · intro hOk
    have hBool : ((b &&& 192#u8) != 128#u8) = true := by
      have := congrArg Option.ofRustM hOk
      simpa [Option.ofRustM, RustM.match.ok] using this
    rw [hEq] at hBool
    exact hBvIff.mp ((bv_utf8_start_iff b.bv).mp hBool)
  · intro hSpec
    have hBool : ((b &&& 192#u8) != 128#u8) = true := by
      rw [hEq]
      exact (bv_utf8_start_iff b.bv).mpr (hBvIff.mpr hSpec)
    rw [hBool]

/-! ## 2. Checkpoint Count & Stride Bounds -/

/-- **Checkpoint Count & Bucket Bounds**: `marks_count byte_len` always returns
    `n ≥ 1` without overflow, and for every `at ≤ byte_len`, `stride_bucket at < n`. -/
theorem marks_count_pos_and_bucket_in_bounds (byte_len «at» : Std.Usize)
    (hLe : «at».val ≤ byte_len.val) :
    ∃ n k : Std.Usize,
      marks_count byte_len = ok n ∧
      stride_bucket «at» = ok k ∧
      1 ≤ n.val ∧
      k.val < n.val := by
  unfold marks_count stride_bucket
  have hStride : STRIDE.val = 64 := by
    unfold STRIDE; decide
  obtain ⟨q, hDiv, hQVal⟩ := div_usize_val byte_len STRIDE (by omega)
  obtain ⟨k, hDivAt, hKVal⟩ := div_usize_val «at» STRIDE (by omega)
  obtain ⟨n, hAdd, hNVal⟩ := wrapping_add_usize_val q 1#usize
  have hOne : (1#usize : Std.Usize).val = 1 := by decide
  have hPow := usize_numBits_pow_gt_64
  have hByteLt : byte_len.val < 2 ^ System.Platform.numBits := byte_len.bv.isLt
  have hQBound : q.val + 1 < 2 ^ System.Platform.numBits := by
    rw [hQVal, hStride]; omega
  have hNExact : n.val = q.val + 1 := by
    rw [hNVal, hOne]
    exact Nat.mod_eq_of_lt hQBound
  refine ⟨n, k, ?_, hDivAt, by omega, ?_⟩
  · rw [hDiv, bind_ok, hAdd]
  · have hDivLe : «at».val / 64 ≤ byte_len.val / 64 := Nat.div_le_div_right hLe
    rw [hKVal, hStride]
    rw [hQVal, hStride] at hNExact
    omega

/-- **Stride End Soundness**: `stride_end from byte_len` is always `≤ byte_len`,
    and whenever `from ≤ byte_len`, it lies in `[from, from + 64]`. -/
theorem stride_bounds_sound («from» byte_len : Std.Usize) :
    ∃ endOff : Std.Usize,
      stride_end «from» byte_len = ok endOff ∧
      endOff.val ≤ byte_len.val ∧
      («from».val ≤ byte_len.val → «from».val ≤ endOff.val ∧ endOff.val ≤ «from».val + 64) := by
  unfold stride_end
  have hStride : STRIDE.val = 64 := by unfold STRIDE; decide
  obtain ⟨e, hAdd, hEVal⟩ := saturating_add_usize_val «from» STRIDE
  rw [hAdd, bind_ok]
  have hFromLeMax : «from».val ≤ Usize.max := by
    have := «from».hBounds
    simp only [Usize.max, Usize.numBits, UScalarTy.numBits] at *
    omega
  have hByteLeMax : byte_len.val ≤ Usize.max := by
    have := byte_len.hBounds
    simp only [Usize.max, Usize.numBits, UScalarTy.numBits] at *
    omega
  by_cases hLt : e < byte_len
  · refine ⟨e, by simp [hLt], ?_, ?_⟩
    · have : e.val < byte_len.val := hLt
      omega
    · intro hLe
      have : e.val < byte_len.val := hLt
      omega
  · refine ⟨byte_len, by simp [hLt], Nat.le_refl _, ?_⟩
    · intro hLe
      have hNotLt : ¬ (e.val < byte_len.val) := hLt
      omega

/-! ## 3. Ring-Buffer Slot Bounds -/

/-- **Next-Slot Bounds**: `next_slot slot` always succeeds and returns a slot `< 4`. -/
theorem next_slot_in_bounds (slot : Std.Usize) :
    ∃ next : Std.Usize, next_slot slot = ok next ∧ next.val < 4 := by
  unfold next_slot
  have hSlots : SLOTS.val = 4 := by unfold SLOTS; decide
  obtain ⟨s1, hAdd, _⟩ := wrapping_add_usize_val slot 1#usize
  obtain ⟨next, hRem, hRemVal⟩ := rem_usize_val s1 SLOTS (by omega)
  refine ⟨next, ?_, ?_⟩
  · rw [hAdd, bind_ok, hRem]
  · rw [hRemVal, hSlots]
    exact Nat.mod_lt _ (by omega)

/-! ## 4. Overflow-Free Interval Containment -/

/-- **Interval Containment Exactness**: `index_covers` returns `ok true` if and only
    if the bases match and `[start, start + len) ⊆ [ix_start, ix_start + ix_len)`
    on unbounded natural numbers (completely free of `usize` overflow). -/
theorem index_covers_iff
    (ix_base ix_start ix_len base start len : Std.Usize) :
    index_covers ix_base ix_start ix_len base start len = ok true ↔
      indexCoversSpec ix_base.val ix_start.val ix_len.val base.val start.val len.val := by
  unfold index_covers indexCoversSpec
  obtain ⟨rel, hRel, hRelVal⟩ := wrapping_sub_usize_val start ix_start
  obtain ⟨rem, hRem, hRemVal⟩ := wrapping_sub_usize_val ix_len rel
  rw [hRel, bind_ok, hRem, bind_ok]
  have hStartLt : start.val < 2 ^ System.Platform.numBits := start.bv.isLt
  have hIxStartLt : ix_start.val < 2 ^ System.Platform.numBits := ix_start.bv.isLt
  have hIxLenLt : ix_len.val < 2 ^ System.Platform.numBits := ix_len.bv.isLt
  constructor
  · intro hOk
    have hBool :
        ((((ix_base == base) && decide (ix_start ≤ start)) && decide (rel ≤ ix_len)) &&
          decide (len ≤ rem)) = true := by
      have := congrArg Option.ofRustM hOk
      simpa [Option.ofRustM, RustM.match.ok] using this
    simp only [Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq] at hBool
    rcases hBool with ⟨⟨⟨hBase, hAfter⟩, hRelIn⟩, hFits⟩
    have hAfterNat : ix_start.val ≤ start.val := hAfter
    have hRelExact : rel.val = start.val - ix_start.val := by
      rw [hRelVal]
      have hEq : 2 ^ System.Platform.numBits - ix_start.val + start.val =
          2 ^ System.Platform.numBits + (start.val - ix_start.val) := by omega
      rw [hEq, Nat.add_mod_left]
      exact Nat.mod_eq_of_lt (by omega)
    have hRelInNat : rel.val ≤ ix_len.val := hRelIn
    have hRemExact : rem.val = ix_len.val - rel.val := by
      rw [hRemVal]
      have hEq : 2 ^ System.Platform.numBits - rel.val + ix_len.val =
          2 ^ System.Platform.numBits + (ix_len.val - rel.val) := by omega
      rw [hEq, Nat.add_mod_left]
      exact Nat.mod_eq_of_lt (by omega)
    have hFitsNat : len.val ≤ rem.val := hFits
    refine ⟨congrArg UScalar.val hBase, hAfterNat, by omega⟩
  · rintro ⟨hBaseVal, hAfterNat, hEndLe⟩
    have hBase : ix_base = base := by
      cases ix_base; cases base
      simp only [UScalar.val] at hBaseVal
      congr 1
      exact BitVec.eq_of_toNat_eq hBaseVal
    have hRelExact : rel.val = start.val - ix_start.val := by
      rw [hRelVal]
      have hEq : 2 ^ System.Platform.numBits - ix_start.val + start.val =
          2 ^ System.Platform.numBits + (start.val - ix_start.val) := by omega
      rw [hEq, Nat.add_mod_left]
      exact Nat.mod_eq_of_lt (by omega)
    have hRelInNat : rel.val ≤ ix_len.val := by omega
    have hRemExact : rem.val = ix_len.val - rel.val := by
      rw [hRemVal]
      have hEq : 2 ^ System.Platform.numBits - rel.val + ix_len.val =
          2 ^ System.Platform.numBits + (ix_len.val - rel.val) := by omega
      rw [hEq, Nat.add_mod_left]
      exact Nat.mod_eq_of_lt (by omega)
    have hFitsNat : len.val ≤ rem.val := by omega
    have hAfter : ix_start ≤ start := hAfterNat
    have hRelIn : rel ≤ ix_len := hRelInNat
    have hFits : len ≤ rem := hFitsNat
    simp [hBase, hAfter, hRelIn, hFits]

/-- **Interval Containment Reflexivity**: every view covers itself. -/
theorem index_covers_refl (b s l : Std.Usize) :
    index_covers b s l b s l = ok true := by
  rw [index_covers_iff]
  exact ⟨rfl, Nat.le_refl _, Nat.le_refl _⟩

/-- **Interval Containment Transitivity**: containment is transitive. -/
theorem index_covers_trans (b s1 l1 s2 l2 s3 l3 : Std.Usize)
    (h12 : index_covers b s1 l1 b s2 l2 = ok true)
    (h23 : index_covers b s2 l2 b s3 l3 = ok true) :
    index_covers b s1 l1 b s3 l3 = ok true := by
  rw [index_covers_iff] at h12 h23 ⊢
  rcases h12 with ⟨_, hA12, hE12⟩
  rcases h23 with ⟨_, hA23, hE23⟩
  exact ⟨rfl, by omega, by omega⟩

/-! ## 5. Scalar Start Counting & Walk Bounds -/

private theorem countStartsSpec_le_length : ∀ bs : List Std.U8, countStartsSpec bs ≤ bs.length
  | [] => by simp [countStartsSpec]
  | b :: rest => by
    simp only [countStartsSpec, List.length_cons]
    have ih := countStartsSpec_le_length rest
    split <;> omega

private theorem count_starts_loop_unfold (bytes : Slice Std.U8) (i count : Std.Usize) :
    count_starts_loop i bytes count =
      (do
        let cf ← count_starts_loop.body bytes i count
        match cf with
        | ControlFlow.cont (i1, count1) => count_starts_loop i1 bytes count1
        | ControlFlow.done r => ok r) := by
  unfold count_starts_loop
  rw [loop]
  congr 1; funext cf; cases cf with | cont p => cases p; rfl | done r => rfl

private theorem count_starts_loop_sound (bytes : Slice Std.U8) :
    ∀ remaining (i count : Std.Usize),
      bytes.val.length - i.val = remaining →
      i.val ≤ bytes.val.length →
      count.val ≤ i.val →
      ∃ res : Std.Usize,
        count_starts_loop i bytes count = ok res ∧
        res.val = count.val + countStartsSpec (bytes.val.drop i.val) ∧
        res.val ≤ bytes.val.length := by
  intro remaining
  induction remaining with
  | zero =>
    intro i count hRem hILe hCntLe
    rw [count_starts_loop_unfold]
    unfold count_starts_loop.body
    rcases slice_get_cases bytes i with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      have hDrop : bytes.val.drop i.val = [] := List.drop_eq_nil_iff.mpr hOut
      refine ⟨count, rfl, ?_, by omega⟩
      simp [hDrop, countStartsSpec]
  | succ prevRem ih =>
    intro i count hRem hILe hCntLe
    have hIn : i.val < bytes.val.length := by omega
    have hLenLt : bytes.val.length < 2 ^ System.Platform.numBits := by
      have hProp := bytes.property
      have hMax : Usize.max = 2 ^ System.Platform.numBits - 1 := by
        simp [Usize.max, Usize.numBits]
      omega
    rw [count_starts_loop_unfold]
    unfold count_starts_loop.body
    rcases slice_get_cases bytes i with ⟨hInB, hGetB⟩ | ⟨hOutB, _⟩
    · rw [hGetB, bind_ok]
      dsimp only
      set b := bytes.val[i.val]'hInB
      have hStartTotal : ∃ b1 : Bool, is_utf8_scalar_start b = ok b1 := by
        unfold is_utf8_scalar_start; simp only [lift, bind_ok]; exact ⟨_, rfl⟩
      obtain ⟨b1, hStartEq⟩ := hStartTotal
      rw [hStartEq, bind_ok]
      simp only [lift, bind_ok]
      set inc : Std.Usize := UScalar.cast_fromBool .Usize b1
      have hIncVal : inc.val = if b1 then 1 else 0 := by
        cases b1
        · change (0#System.Platform.numBits).toNat = 0; simp
        · have hPow := usize_numBits_pow_gt_64
          change (1#System.Platform.numBits).toNat = 1
          rw [BitVec.toNat_ofNat]
          exact Nat.mod_eq_of_lt (by omega)
      obtain ⟨count1, hCntAdd, hCnt1Val⟩ := wrapping_add_usize_val count inc
      obtain ⟨i2, hIAdd, hI2Val⟩ := wrapping_add_usize_val i 1#usize
      rw [hCntAdd, bind_ok, hIAdd, bind_ok]
      simp only [bind_ok]
      have hOne : (1#usize : Std.Usize).val = 1 := by decide
      have hI2Exact : i2.val = i.val + 1 := by
        rw [hI2Val, hOne]
        exact Nat.mod_eq_of_lt (by omega)
      have hIncLe1 : inc.val ≤ 1 := by cases b1 <;> simp [hIncVal]
      have hCnt1Exact : count1.val = count.val + inc.val := by
        rw [hCnt1Val]
        exact Nat.mod_eq_of_lt (by omega)
      have hTail := ih i2 count1 (by omega) (by omega) (by omega)
      obtain ⟨res, hResEq, hResVal, hResLe⟩ := hTail
      refine ⟨res, hResEq, ?_, hResLe⟩
      have hDropCons : bytes.val.drop i.val = b :: bytes.val.drop (i.val + 1) :=
        List.drop_eq_getElem_cons hInB
      rw [hDropCons, countStartsSpec]
      have hFlagMatch :
          (if b.val < 128 ∨ b.val ≥ 192 then 1 else 0) = inc.val := by
        have hIff := is_utf8_scalar_start_iff b
        unfold isUtf8ScalarStartSpec at hIff
        rw [hStartEq] at hIff
        cases b1 with
        | true =>
          have hSpec : b.val < 128 ∨ b.val ≥ 192 := hIff.mp rfl
          simp [hSpec, hIncVal]
        | false =>
          have hNotSpec : ¬ (b.val < 128 ∨ b.val ≥ 192) := by
            intro hS
            have hEq := hIff.mpr hS
            have hOpt := congrArg Option.ofRustM hEq
            simp [Option.ofRustM, RustM.match.ok] at hOpt
          simp [hNotSpec, hIncVal]
      rw [hResVal, hI2Exact, hCnt1Exact, hFlagMatch]
      omega
    · omega

/-- **Scalar Start Count Soundness**: `pure_scalars::count_starts` computes the
    exact mathematical UTF-8 scalar start count and is bounded by `bytes.val.length`. -/
theorem count_starts_sound (bytes : Slice Std.U8) :
    ∃ cnt : Std.Usize,
      count_starts bytes = ok cnt ∧
      cnt.val = countStartsSpec bytes.val ∧
      cnt.val ≤ bytes.val.length := by
  unfold count_starts
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  obtain ⟨res, hEq, hVal, hLe⟩ :=
    count_starts_loop_sound bytes bytes.val.length 0#usize 0#usize (by omega) (by omega) (by omega)
  refine ⟨res, hEq, ?_, hLe⟩
  simpa [hZero] using hVal

private theorem walk_scalar_offset_loop_unfold
    (bytes : Slice Std.U8) (index «at» seen : Std.Usize) :
    walk_scalar_offset_loop «at» bytes index seen =
      (do
        let cf ← walk_scalar_offset_loop.body bytes index «at» seen
        match cf with
        | ControlFlow.cont (at1, seen1) => walk_scalar_offset_loop at1 bytes index seen1
        | ControlFlow.done r => ok r) := by
  unfold walk_scalar_offset_loop
  rw [loop]
  congr 1; funext cf; cases cf with | cont p => cases p; rfl | done r => rfl

private theorem walk_scalar_offset_loop_in_bounds (bytes : Slice Std.U8) (index : Std.Usize) :
    ∀ remaining («at» seen : Std.Usize),
      bytes.val.length - «at».val = remaining →
      ∃ off : Std.Usize,
        walk_scalar_offset_loop «at» bytes index seen = ok off ∧
        off.val ≤ bytes.val.length := by
  intro remaining
  induction remaining with
  | zero =>
    intro «at» seen hRem
    rw [walk_scalar_offset_loop_unfold]
    unfold walk_scalar_offset_loop.body
    rcases slice_get_cases bytes «at» with ⟨hIn, _⟩ | ⟨hOut, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
      refine ⟨Slice.len bytes, rfl, ?_⟩
      simp [Slice.len]
  | succ prevRem ih =>
    intro «at» seen hRem
    have hIn : «at».val < bytes.val.length := by omega
    have hLenLt : bytes.val.length < 2 ^ System.Platform.numBits := by
      have hProp := bytes.property
      have hMax : Usize.max = 2 ^ System.Platform.numBits - 1 := by
        simp [Usize.max, Usize.numBits]
      omega
    rw [walk_scalar_offset_loop_unfold]
    unfold walk_scalar_offset_loop.body
    rcases slice_get_cases bytes «at» with ⟨hInB, hGetB⟩ | ⟨hOutB, _⟩
    · rw [hGetB, bind_ok]
      dsimp only
      set b := bytes.val[«at».val]'hInB
      have hStartTotal : ∃ b1 : Bool, is_utf8_scalar_start b = ok b1 := by
        unfold is_utf8_scalar_start; simp only [lift, bind_ok]; exact ⟨_, rfl⟩
      obtain ⟨b1, hStartEq⟩ := hStartTotal
      rw [hStartEq, bind_ok]
      have hOne : (1#usize : Std.Usize).val = 1 := by decide
      cases b1 with
      | true =>
        simp only [↓reduceIte]
        by_cases hHit : seen = index
        · simp only [hHit, ↓reduceIte, bind_ok]
          exact ⟨«at», rfl, by omega⟩
        · simp only [hHit, ↓reduceIte]
          obtain ⟨seen1, hSeenAdd, _⟩ := wrapping_add_usize_val seen 1#usize
          obtain ⟨at1, hAtAdd, hAt1Val⟩ := wrapping_add_usize_val «at» 1#usize
          rw [hSeenAdd, bind_ok, hAtAdd, bind_ok]
          simp only [bind_ok]
          have hAt1Exact : at1.val = «at».val + 1 := by
            rw [hAt1Val, hOne]
            exact Nat.mod_eq_of_lt (by omega)
          exact ih at1 seen1 (by omega)
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte]
        obtain ⟨at1, hAtAdd, hAt1Val⟩ := wrapping_add_usize_val «at» 1#usize
        rw [hAtAdd, bind_ok]
        simp only [bind_ok]
        have hAt1Exact : at1.val = «at».val + 1 := by
          rw [hAt1Val, hOne]
          exact Nat.mod_eq_of_lt (by omega)
        exact ih at1 seen (by omega)
    · omega

/-- **Scalar Walk Bounds**: `pure_scalars::walk_scalar_offset` always terminates
    with an offset `≤ bytes.val.length`. -/
theorem walk_scalar_offset_in_bounds (bytes : Slice Std.U8) (index : Std.Usize) :
    ∃ off : Std.Usize,
      walk_scalar_offset bytes index = ok off ∧
      off.val ≤ bytes.val.length := by
  unfold walk_scalar_offset
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  exact walk_scalar_offset_loop_in_bounds bytes index bytes.val.length 0#usize 0#usize (by omega)

/-! ## 6. Binary Search Checkpoint Bucket Soundness -/

private theorem slice_get_u32_cases (slice : Slice Std.U32) (idx : Std.Usize) :
    (∃ (hIn : idx.val < slice.val.length),
      slice_get_u32 slice idx = ok (core.option.Option.Some (slice.val[idx.val]'hIn))) ∨
    (slice.val.length ≤ idx.val ∧
      slice_get_u32 slice idx = ok core.option.Option.None) := by
  unfold slice_get_u32
  rcases slice_get_cases slice idx with ⟨hIn, hGet⟩ | ⟨hOut, hGet⟩
  · left
    exact ⟨hIn, by rw [hGet, bind_ok]⟩
  · right
    exact ⟨hOut, by rw [hGet, bind_ok]⟩

private theorem partition_bucket_loop_unfold
    (marks : Slice Std.U32) (g lo hi : Std.Usize) :
    partition_bucket_loop marks g lo hi =
      (do
        let cf ← partition_bucket_loop.body marks g lo hi
        match cf with
        | ControlFlow.cont (lo1, hi1) => partition_bucket_loop marks g lo1 hi1
        | ControlFlow.done r => ok r) := by
  unfold partition_bucket_loop
  rw [loop]
  congr 1; funext cf; cases cf with | cont p => cases p; rfl | done r => rfl

private theorem partition_bucket_loop_sound
    (marks : Slice Std.U32) (g : Std.Usize)
    (hSorted : MarksSorted marks.val)
    (hNonEmpty : 0 < marks.val.length)
    (hZeroMark : (marks.val[0]'hNonEmpty).val = 0) :
    ∀ bound (lo hi : Std.Usize),
      hi.val - lo.val ≤ bound →
      lo.val ≤ hi.val →
      hi.val ≤ marks.val.length →
      (∀ i (hiLt : i < marks.val.length), i < lo.val → (marks.val[i]'hiLt).val ≤ g.val) →
      (∀ i (hiLt : i < marks.val.length), hi.val ≤ i → g.val < (marks.val[i]'hiLt).val) →
      ∃ k : Std.Usize,
        partition_bucket_loop marks g lo hi = ok k ∧
        ∃ hK : k.val < marks.val.length,
          (marks.val[k.val]'hK).val ≤ g.val ∧
          (∀ hNext : k.val + 1 < marks.val.length, g.val < (marks.val[k.val + 1]'hNext).val) := by
  intro bound
  induction bound with
  | zero =>
    intro lo hi hBound hLe hHiLe hLeft hRight
    have hEq : lo.val = hi.val := by omega
    rw [partition_bucket_loop_unfold]
    unfold partition_bucket_loop.body
    have hNotLt : ¬ (lo < hi) := by
      change ¬ (lo.val < hi.val); omega
    simp only [hNotLt, ↓reduceIte]
    obtain ⟨k, hSub, hKVal⟩ := saturating_sub_usize_val lo 1#usize
    rw [hSub, bind_ok]
    simp only [bind_ok]
    have hOne : (1#usize : Std.Usize).val = 1 := by decide
    have hLoPos : 0 < lo.val := by
      by_contra hZero
      have hHiZero : hi.val = 0 := by omega
      have hGt := hRight 0 hNonEmpty (by omega)
      omega
    have hKExact : k.val = lo.val - 1 := by rw [hKVal, hOne]
    have hKIn : k.val < marks.val.length := by omega
    refine ⟨k, rfl, hKIn, ?_, ?_⟩
    · exact hLeft k.val hKIn (by omega)
    · intro hNext
      exact hRight (k.val + 1) hNext (by omega)
  | succ prevBound ih =>
    intro lo hi hBound hLe hHiLe hLeft hRight
    by_cases hLt : lo < hi
    · have hLtNat : lo.val < hi.val := hLt
      have hLenLt : marks.val.length < 2 ^ System.Platform.numBits := by
        have hProp := marks.property
        have hMax : Usize.max = 2 ^ System.Platform.numBits - 1 := by
          simp [Usize.max, Usize.numBits]
        omega
      rw [partition_bucket_loop_unfold]
      unfold partition_bucket_loop.body
      simp only [hLt, ↓reduceIte]
      obtain ⟨diff, hDiff, hDiffVal⟩ := wrapping_sub_usize_val hi lo
      have hTwo : (2#usize : Std.Usize).val = 2 := by decide
      obtain ⟨half, hHalf, hHalfVal⟩ := div_usize_val diff 2#usize (by omega)
      obtain ⟨mid, hMid, hMidVal⟩ := wrapping_add_usize_val lo half
      have hDiffExact : diff.val = hi.val - lo.val := by
        rw [hDiffVal]
        have hEq : 2 ^ System.Platform.numBits - lo.val + hi.val =
            2 ^ System.Platform.numBits + (hi.val - lo.val) := by omega
        rw [hEq, Nat.add_mod_left]
        exact Nat.mod_eq_of_lt (by omega)
      have hHalfExact : half.val = (hi.val - lo.val) / 2 := by
        rw [hHalfVal, hTwo, hDiffExact]
      have hMidExact : mid.val = lo.val + (hi.val - lo.val) / 2 := by
        rw [hMidVal, hHalfExact]
        exact Nat.mod_eq_of_lt (by omega)
      have hMidIn : mid.val < marks.val.length := by omega
      rw [hDiff, bind_ok, hHalf, bind_ok, hMid, bind_ok]
      rcases slice_get_u32_cases marks mid with ⟨hInM, hGetM⟩ | ⟨hOutM, _⟩
      · rw [hGetM, bind_ok]
        simp only [lift, bind_ok]
        set v := marks.val[mid.val]'hInM
        set vUsize : Std.Usize := UScalar.cast .Usize v
        have hVCast : vUsize.val = v.val := by
          have hBits := usize_bits_ge_32
          have hVLt : v.val < 2 ^ System.Platform.numBits := by
            have hV32 : v.val < 2 ^ 32 := v.bv.isLt
            have hPow : 2 ^ 32 ≤ 2 ^ System.Platform.numBits :=
              Nat.pow_le_pow_right (by omega) hBits
            omega
          change (v.bv.setWidth System.Platform.numBits).toNat = v.bv.toNat
          rw [BitVec.toNat_setWidth]
          exact Nat.mod_eq_of_lt hVLt
        by_cases hLeG : vUsize ≤ g
        · simp only [hLeG, ↓reduceIte]
          obtain ⟨lo1, hLo1, hLo1Val⟩ := wrapping_add_usize_val mid 1#usize
          rw [hLo1, bind_ok]
          simp only [bind_ok]
          have hOne : (1#usize : Std.Usize).val = 1 := by decide
          have hLo1Exact : lo1.val = mid.val + 1 := by
            rw [hLo1Val, hOne]
            exact Nat.mod_eq_of_lt (by omega)
          have hLeGNat : (marks.val[mid.val]'hInM).val ≤ g.val := by
            have : vUsize.val ≤ g.val := hLeG
            change v.val ≤ g.val
            omega
          apply ih lo1 hi (by omega) (by omega) hHiLe
          · intro i hiLt hILtLo1
            have hILeMid : i ≤ mid.val := by omega
            have hMono := hSorted i mid.val hiLt hInM hILeMid
            omega
          · exact hRight
        · simp only [hLeG, ↓reduceIte, bind_ok]
          have hGtGNat : g.val < (marks.val[mid.val]'hInM).val := by
            have : ¬ (vUsize.val ≤ g.val) := hLeG
            change g.val < v.val
            omega
          apply ih lo mid (by omega) (by omega) (by omega)
          · exact hLeft
          · intro i hiLt hMidLeI
            have hMono := hSorted mid.val i hInM hiLt hMidLeI
            omega
      · omega
    · have hEq : lo.val = hi.val := by
        have : ¬ (lo.val < hi.val) := hLt
        omega
      exact ih lo hi (by omega) hLe hHiLe hLeft hRight

/-- **Binary-Search Checkpoint Bucket Soundness**: on any non-empty sorted `marks`
    slice with `marks[0] = 0`, `pure_scalars::partition_bucket marks g` returns a
    valid index `k < marks.length` with `marks[k] ≤ g` and (when `k + 1 < marks.length`)
    `g < marks[k + 1]`. -/
theorem partition_bucket_sound
    (marks : Slice Std.U32) (g : Std.Usize)
    (hSorted : MarksSorted marks.val)
    (hNonEmpty : 0 < marks.val.length)
    (hZeroMark : (marks.val[0]'hNonEmpty).val = 0) :
    ∃ k : Std.Usize,
      partition_bucket marks g = ok k ∧
      ∃ hK : k.val < marks.val.length,
        (marks.val[k.val]'hK).val ≤ g.val ∧
        (∀ hNext : k.val + 1 < marks.val.length, g.val < (marks.val[k.val + 1]'hNext).val) := by
  unfold partition_bucket
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  have hLenVal : (Slice.len marks).val = marks.val.length := by simp [Slice.len]
  exact partition_bucket_loop_sound marks g hSorted hNonEmpty hZeroMark
    marks.val.length 0#usize (Slice.len marks)
    (by omega) (by omega) (by omega)
    (fun i _ hLt => by omega)
    (fun i hIn hGe => by omega)

end BuriKernel.Verification.PureScalars
