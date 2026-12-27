import BuriKernel.Verification.SvgAllowlistSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's SVG Icon Allowlist Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.svg_allowlist.*`), which is called directly by
`crates/semantics/src/compiler/semantics/icons.rs`:

1. `is_allowed_svg_tag_sound`: Hax-extracted `svg_allowlist.is_allowed_svg_tag`
   returns `ok true` if and only if the input byte slice is in the exact 9
   allowed SVG tags (`svg`, `g`, `path`, `rect`, `circle`, `ellipse`, `line`,
   `polyline`, `polygon`). Consequently, `script`, `foreignObject`, `iframe`,
   `use`, etc. are unconditionally rejected.
2. `is_allowed_svg_attr_sound`: Hax-extracted `svg_allowlist.is_allowed_svg_attr`
   returns `ok true` if and only if the input byte slice is in the exact 26
   allowed SVG attributes. Consequently, `onload`, `onclick`, `href`,
   `xlink:href`, `style`, etc. are unconditionally rejected.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.svg_allowlist
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.SvgAllowlist

private def BytesMatchFrom (lhs rhs : List Std.U8) (start : Nat) : Prop :=
  ∀ pos, start ≤ pos → (hIn : pos < lhs.length) → rhs[pos]? = some (lhs[pos]'hIn)

private theorem slice_get_some (slice : Slice Std.U8) (idx : Std.Usize)
    (hIn : idx.val < slice.val.length) :
    core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) slice idx =
      ok (some (slice.val[idx.val]'hIn)) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hLt : idx < Slice.len slice := by simpa [Slice.len] using hIn
  have hG : slice[idx]? = some (slice.val[idx.val]'hIn) := by
    change slice.val[idx.val]? = some (slice.val[idx.val]'hIn)
    exact List.getElem?_eq_getElem hIn
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]

private theorem slice_get_none (slice : Slice Std.U8) (idx : Std.Usize)
    (hOut : ¬ idx.val < slice.val.length) :
    core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) slice idx =
      ok none := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hNotLt : ¬ (idx < Slice.len slice) := by simpa [Slice.len] using hOut
  simp only [hNotLt, ↓reduceIte]

private theorem byte_at_eq_sound (rhs : Slice Std.U8) (idx : Std.Usize) (expected : Std.U8) :
    ∃ res : Bool, byte_at_eq rhs idx expected = ok res ∧
      (res = true ↔ rhs.val[idx.val]? = some expected) := by
  unfold byte_at_eq
  by_cases hIn : idx.val < rhs.val.length
  · rw [slice_get_some rhs idx hIn, bind_ok]
    refine ⟨decide (expected = rhs.val[idx.val]'hIn), rfl, ?_⟩
    rw [decide_eq_true_eq, List.getElem?_eq_getElem hIn]
    constructor
    · intro h; rw [h]
    · intro h; injection h with hEq; exact hEq.symm
  · rw [slice_get_none rhs idx hIn, bind_ok]
    refine ⟨false, rfl, ?_⟩
    have hNone : rhs.val[idx.val]? = none := List.getElem?_eq_none (Nat.le_of_not_lt hIn)
    simp [hNone]

private theorem bytes_eq_loop_sound (lhs rhs : Slice Std.U8) :
    ∀ (rem : Nat) (idx : Std.Usize) (acc : Bool),
      lhs.val.length - idx.val = rem →
      ∃ res : Bool, bytes_eq_loop idx lhs rhs acc = ok res ∧
        (res = true ↔ acc = true ∧ BytesMatchFrom lhs.val rhs.val idx.val) := by
  intro rem
  induction rem with
  | zero =>
    intro idx acc hRem
    have hGe : lhs.val.length ≤ idx.val := by omega
    unfold bytes_eq_loop
    rw [loop]
    unfold bytes_eq_loop.body
    dsimp only
    rw [slice_get_none lhs idx (by omega), bind_ok, bind_ok]
    refine ⟨acc, rfl, ?_⟩
    constructor
    · intro hAcc
      exact ⟨hAcc, fun pos hPos hIn => by omega⟩
    · intro h; exact h.1
  | succ prevRem ih =>
    intro idx acc hRem
    have hIn : idx.val < lhs.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := lhs.property; omega
    have hNextVal := saturating_add_one_val idx hIdxLtMax
    obtain ⟨bEq, hBEq, hBSpec⟩ := byte_at_eq_sound rhs idx (lhs.val[idx.val]'hIn)
    obtain ⟨res, hRec, hRecSpec⟩ :=
      ih (UScalar.saturating_add idx 1#usize) (acc && bEq) (by omega)
    refine ⟨res, ?_, ?_⟩
    · unfold bytes_eq_loop
      rw [loop]
      unfold bytes_eq_loop.body
      dsimp only
      rw [slice_get_some lhs idx hIn, bind_ok]
      dsimp only
      rw [hBEq, bind_ok, saturating_add_usize_eq, bind_ok, bind_ok]
      exact hRec
    · rw [hRecSpec, Bool.and_eq_true, hBSpec]
      constructor
      · rintro ⟨⟨hAcc, hHere⟩, hTail⟩
        refine ⟨hAcc, fun pos hGe hPosIn => ?_⟩
        by_cases hEq : pos = idx.val
        · subst hEq; exact hHere
        · exact hTail pos (by omega) hPosIn
      · rintro ⟨hAcc, hAll⟩
        refine ⟨⟨hAcc, hAll idx.val (Nat.le_refl _) hIn⟩, fun pos hGe hPosIn => ?_⟩
        exact hAll pos (by omega) hPosIn

private theorem bytes_eq_sound (lhs rhs : Slice Std.U8) :
    ∃ res : Bool, bytes_eq lhs rhs = ok res ∧ (res = true ↔ lhs.val = rhs.val) := by
  unfold bytes_eq core.slice.Slice.len rust_primitives.slice.slice_length
  simp only [bind_ok]
  obtain ⟨res, hLoop, hSpec⟩ :=
    bytes_eq_loop_sound lhs rhs lhs.val.length 0#usize (decide (lhs.len = rhs.len)) (by simp)
  refine ⟨res, hLoop, ?_⟩
  rw [hSpec, decide_eq_true_eq]
  constructor
  · rintro ⟨hLen, hAll⟩
    have hLenNat : lhs.val.length = rhs.val.length := by
      have := congrArg UScalar.val hLen
      simpa [Slice.len] using this
    apply List.ext_getElem hLenNat
    intro i hL hR
    have hSome := hAll i (Nat.zero_le i) hL
    rw [List.getElem?_eq_getElem hR] at hSome
    injection hSome with hEq
    exact hEq.symm
  · intro hEq
    refine ⟨?_, ?_⟩
    · apply UScalar.eq_of_val_eq
      simp [Slice.len, hEq]
    · intro pos _ hIn
      have hInR : pos < rhs.val.length := by rw [← hEq]; exact hIn
      rw [List.getElem?_eq_getElem hInR]
      simp [hEq]

private theorem array_as_slice_eq {n : Std.Usize} (arr : Array Std.U8 n) :
    ∃ s : Slice Std.U8, core.array.Array.as_slice arr = ok s ∧ s.val = arr.val := by
  refine ⟨Array.to_slice arr, ?_, by simp [Array.to_slice]⟩
  simp [core.array.Array.as_slice, rust_primitives.slice.array_as_slice]

private theorem is_allowed_svg_tag_4_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_tag_4 bytes = ok res ∧
      (res = true ↔
        bytes.val = [112#u8, 97#u8, 116#u8, 104#u8] ∨
        bytes.val = [114#u8, 101#u8, 99#u8, 116#u8] ∨
        bytes.val = [108#u8, 105#u8, 110#u8, 101#u8]) := by
  unfold is_allowed_svg_tag_4
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq (Array.make 4#usize [112#u8, 97#u8, 116#u8, 104#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq (Array.make 4#usize [114#u8, 101#u8, 99#u8, 116#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  obtain ⟨s2, hS2, hV2⟩ := array_as_slice_eq (Array.make 4#usize [108#u8, 105#u8, 110#u8, 101#u8])
  obtain ⟨b2, hB2, hP2⟩ := bytes_eq_sound bytes s2
  refine ⟨(b0 || b1) || b2, ?_, ?_⟩
  · simp [hS0, hB0, hS1, hB1, hS2, hB2]
  · simp only [Bool.or_eq_true, hP0, hP1, hP2, hV0, hV1, hV2, Array.make_val, or_assoc]

private theorem is_allowed_svg_tag_7_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_tag_7 bytes = ok res ∧
      (res = true ↔
        bytes.val = [101#u8, 108#u8, 108#u8, 105#u8, 112#u8, 115#u8, 101#u8] ∨
        bytes.val = [112#u8, 111#u8, 108#u8, 121#u8, 103#u8, 111#u8, 110#u8]) := by
  unfold is_allowed_svg_tag_7
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq
    (Array.make 7#usize [101#u8, 108#u8, 108#u8, 105#u8, 112#u8, 115#u8, 101#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq
    (Array.make 7#usize [112#u8, 111#u8, 108#u8, 121#u8, 103#u8, 111#u8, 110#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  refine ⟨b0 || b1, ?_, ?_⟩
  · simp [hS0, hB0, hS1, hB1]
  · simp only [Bool.or_eq_true, hP0, hP1, hV0, hV1, Array.make_val]

/-- **SVG Tag Allowlist Soundness Theorem**: Hax-extracted
    `svg_allowlist.is_allowed_svg_tag` returns `ok true` if and only if `bytes`
    is in the exact 9 allowed SVG tags (`svg`, `g`, `path`, `rect`, `circle`,
    `ellipse`, `line`, `polyline`, `polygon`). -/
theorem is_allowed_svg_tag_sound (bytes : Slice Std.U8) :
    ∃ res : Bool,
      is_allowed_svg_tag bytes = ok res ∧
      (res = true ↔ AllowedSvgTagSpec bytes.val) := by
  unfold is_allowed_svg_tag core.slice.Slice.len rust_primitives.slice.slice_length
  rw [bind_ok]
  have hLenVal : bytes.len.val = bytes.val.length := by simp [Slice.len]
  unfold AllowedSvgTagSpec AllowedSvgTags
  simp only [List.mem_cons, List.not_mem_nil, or_false]
  split
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq (Array.make 1#usize [103#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; exact Or.inr (Or.inl h)
    · intro h
      have hLen1 : bytes.val.length = 1 := by omega
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen1; simp at hLen1)
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq (Array.make 3#usize [115#u8, 118#u8, 103#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; exact Or.inl h
    · intro h
      have hLen3 : bytes.val.length = 3 := by omega
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen3; simp at hLen3)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_tag_4_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h | h)
      · exact Or.inr (Or.inr (Or.inl h))
      · exact Or.inr (Or.inr (Or.inr (Or.inl h)))
      · exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h))))))
    · intro h
      have hLen4 : bytes.val.length = 4 := by omega
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (try (first | exact Or.inl h | exact Or.inr (Or.inl h) | exact Or.inr (Or.inr h))) <;>
        (rw [h] at hLen4; simp at hLen4)
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq
      (Array.make 6#usize [99#u8, 105#u8, 114#u8, 99#u8, 108#u8, 101#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h))))
    · intro h
      have hLen6 : bytes.val.length = 6 := by omega
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen6; simp at hLen6)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_tag_7_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h)
      · exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h)))))
      · exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr h)))))))
    · intro h
      have hLen7 : bytes.val.length = 7 := by omega
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (try (first | exact Or.inl h | exact Or.inr h)) <;>
        (rw [h] at hLen7; simp at hLen7)
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq
      (Array.make 8#usize [112#u8, 111#u8, 108#u8, 121#u8, 108#u8, 105#u8, 110#u8, 101#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; exact Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inr (Or.inl h)))))))
    · intro h
      have hLen8 : bytes.val.length = 8 := by omega
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen8; simp at hLen8)
  · refine ⟨false, rfl, ?_⟩
    constructor
    · intro h; cases h
    · intro h
      rcases h with h | h | h | h | h | h | h | h | h <;>
        (rw [h] at hLenVal; simp at hLenVal; simp_all)

private theorem is_allowed_svg_attr_1_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_1 bytes = ok res ∧
      (res = true ↔
        bytes.val = [100#u8] ∨ bytes.val = [120#u8] ∨
        bytes.val = [121#u8] ∨ bytes.val = [114#u8]) := by
  unfold is_allowed_svg_attr_1
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq (Array.make 1#usize [100#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq (Array.make 1#usize [120#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  obtain ⟨s2, hS2, hV2⟩ := array_as_slice_eq (Array.make 1#usize [121#u8])
  obtain ⟨b2, hB2, hP2⟩ := bytes_eq_sound bytes s2
  obtain ⟨s3, hS3, hV3⟩ := array_as_slice_eq (Array.make 1#usize [114#u8])
  obtain ⟨b3, hB3, hP3⟩ := bytes_eq_sound bytes s3
  refine ⟨((b0 || b1) || b2) || b3, by simp [hS0, hB0, hS1, hB1, hS2, hB2, hS3, hB3], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hP2, hP3, hV0, hV1, hV2, hV3, Array.make_val, or_assoc]

private theorem is_allowed_svg_attr_2_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_2 bytes = ok res ∧
      (res = true ↔
        bytes.val = [120#u8, 49#u8] ∨ bytes.val = [121#u8, 49#u8] ∨
        bytes.val = [120#u8, 50#u8] ∨ bytes.val = [121#u8, 50#u8] ∨
        bytes.val = [99#u8, 120#u8] ∨ bytes.val = [99#u8, 121#u8] ∨
        bytes.val = [114#u8, 120#u8] ∨ bytes.val = [114#u8, 121#u8]) := by
  unfold is_allowed_svg_attr_2
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq (Array.make 2#usize [120#u8, 49#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq (Array.make 2#usize [121#u8, 49#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  obtain ⟨s2, hS2, hV2⟩ := array_as_slice_eq (Array.make 2#usize [120#u8, 50#u8])
  obtain ⟨b2, hB2, hP2⟩ := bytes_eq_sound bytes s2
  obtain ⟨s3, hS3, hV3⟩ := array_as_slice_eq (Array.make 2#usize [121#u8, 50#u8])
  obtain ⟨b3, hB3, hP3⟩ := bytes_eq_sound bytes s3
  obtain ⟨s4, hS4, hV4⟩ := array_as_slice_eq (Array.make 2#usize [99#u8, 120#u8])
  obtain ⟨b4, hB4, hP4⟩ := bytes_eq_sound bytes s4
  obtain ⟨s5, hS5, hV5⟩ := array_as_slice_eq (Array.make 2#usize [99#u8, 121#u8])
  obtain ⟨b5, hB5, hP5⟩ := bytes_eq_sound bytes s5
  obtain ⟨s6, hS6, hV6⟩ := array_as_slice_eq (Array.make 2#usize [114#u8, 120#u8])
  obtain ⟨b6, hB6, hP6⟩ := bytes_eq_sound bytes s6
  obtain ⟨s7, hS7, hV7⟩ := array_as_slice_eq (Array.make 2#usize [114#u8, 121#u8])
  obtain ⟨b7, hB7, hP7⟩ := bytes_eq_sound bytes s7
  refine ⟨(((b0 || b1) || b2) || b3) || (((b4 || b5) || b6) || b7),
    by simp [hS0, hB0, hS1, hB1, hS2, hB2, hS3, hB3, hS4, hB4, hS5, hB5, hS6, hB6, hS7, hB7], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hP2, hP3, hP4, hP5, hP6, hP7,
    hV0, hV1, hV2, hV3, hV4, hV5, hV6, hV7, Array.make_val, or_assoc]

private theorem is_allowed_svg_attr_5_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_5 bytes = ok res ∧
      (res = true ↔
        bytes.val = [120#u8, 109#u8, 108#u8, 110#u8, 115#u8] ∨
        bytes.val = [119#u8, 105#u8, 100#u8, 116#u8, 104#u8]) := by
  unfold is_allowed_svg_attr_5
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq (Array.make 5#usize [120#u8, 109#u8, 108#u8, 110#u8, 115#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq (Array.make 5#usize [119#u8, 105#u8, 100#u8, 116#u8, 104#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  refine ⟨b0 || b1, by simp [hS0, hB0, hS1, hB1], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hV0, hV1, Array.make_val]

private theorem is_allowed_svg_attr_6_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_6 bytes = ok res ∧
      (res = true ↔
        bytes.val = [104#u8, 101#u8, 105#u8, 103#u8, 104#u8, 116#u8] ∨
        bytes.val = [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8] ∨
        bytes.val = [112#u8, 111#u8, 105#u8, 110#u8, 116#u8, 115#u8]) := by
  unfold is_allowed_svg_attr_6
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq (Array.make 6#usize [104#u8, 101#u8, 105#u8, 103#u8, 104#u8, 116#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq (Array.make 6#usize [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  obtain ⟨s2, hS2, hV2⟩ := array_as_slice_eq (Array.make 6#usize [112#u8, 111#u8, 105#u8, 110#u8, 116#u8, 115#u8])
  obtain ⟨b2, hB2, hP2⟩ := bytes_eq_sound bytes s2
  refine ⟨(b0 || b1) || b2, by simp [hS0, hB0, hS1, hB1, hS2, hB2], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hP2, hV0, hV1, hV2, Array.make_val, or_assoc]

private theorem is_allowed_svg_attr_7_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_7 bytes = ok res ∧
      (res = true ↔
        bytes.val = [118#u8, 105#u8, 101#u8, 119#u8, 66#u8, 111#u8, 120#u8] ∨
        bytes.val = [111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8]) := by
  unfold is_allowed_svg_attr_7
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq (Array.make 7#usize [118#u8, 105#u8, 101#u8, 119#u8, 66#u8, 111#u8, 120#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq (Array.make 7#usize [111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  refine ⟨b0 || b1, by simp [hS0, hB0, hS1, hB1], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hV0, hV1, Array.make_val]

private theorem is_allowed_svg_attr_12_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_12 bytes = ok res ∧
      (res = true ↔
        bytes.val = [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 119#u8, 105#u8, 100#u8, 116#u8, 104#u8] ∨
        bytes.val = [102#u8, 105#u8, 108#u8, 108#u8, 45#u8, 111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8]) := by
  unfold is_allowed_svg_attr_12
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq
    (Array.make 12#usize [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 119#u8, 105#u8, 100#u8, 116#u8, 104#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq
    (Array.make 12#usize [102#u8, 105#u8, 108#u8, 108#u8, 45#u8, 111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  refine ⟨b0 || b1, by simp [hS0, hB0, hS1, hB1], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hV0, hV1, Array.make_val]

private theorem is_allowed_svg_attr_14_sound (bytes : Slice Std.U8) :
    ∃ res : Bool, is_allowed_svg_attr_14 bytes = ok res ∧
      (res = true ↔
        bytes.val = [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 108#u8, 105#u8, 110#u8, 101#u8, 99#u8, 97#u8, 112#u8] ∨
        bytes.val = [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8]) := by
  unfold is_allowed_svg_attr_14
  obtain ⟨s0, hS0, hV0⟩ := array_as_slice_eq
    (Array.make 14#usize [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 108#u8, 105#u8, 110#u8, 101#u8, 99#u8, 97#u8, 112#u8])
  obtain ⟨b0, hB0, hP0⟩ := bytes_eq_sound bytes s0
  obtain ⟨s1, hS1, hV1⟩ := array_as_slice_eq
    (Array.make 14#usize [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 111#u8, 112#u8, 97#u8, 99#u8, 105#u8, 116#u8, 121#u8])
  obtain ⟨b1, hB1, hP1⟩ := bytes_eq_sound bytes s1
  refine ⟨b0 || b1, by simp [hS0, hB0, hS1, hB1], ?_⟩
  simp only [Bool.or_eq_true, hP0, hP1, hV0, hV1, Array.make_val]

/-- **SVG Attribute Allowlist Soundness Theorem**: Hax-extracted
    `svg_allowlist.is_allowed_svg_attr` returns `ok true` if and only if `bytes`
    is in the exact 26 allowed SVG drawing attributes. -/
theorem is_allowed_svg_attr_sound (bytes : Slice Std.U8) :
    ∃ res : Bool,
      is_allowed_svg_attr bytes = ok res ∧
      (res = true ↔ AllowedSvgAttrSpec bytes.val) := by
  unfold is_allowed_svg_attr core.slice.Slice.len rust_primitives.slice.slice_length
  rw [bind_ok]
  have hLenVal : bytes.len.val = bytes.val.length := by simp [Slice.len]
  unfold AllowedSvgAttrSpec AllowedSvgAttrs
  simp only [List.mem_cons, List.not_mem_nil, or_false]
  split
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_1_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h | h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 1 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_2_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h | h | h | h | h | h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 2 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq (Array.make 4#usize [102#u8, 105#u8, 108#u8, 108#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; simp [h]
    · intro h
      have hLen : bytes.val.length = 4 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_5_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 5 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_6_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 6 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_7_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 7 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq
      (Array.make 9#usize [116#u8, 114#u8, 97#u8, 110#u8, 115#u8, 102#u8, 111#u8, 114#u8, 109#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; simp [h]
    · intro h
      have hLen : bytes.val.length = 9 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_12_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 12 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨b, hB, hP⟩ := is_allowed_svg_attr_14_sound bytes
    refine ⟨b, hB, ?_⟩
    rw [hP]
    constructor
    · rintro (h | h) <;> simp [h]
    · intro h
      have hLen : bytes.val.length = 14 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try simp [h]) <;> (rw [h] at hLen; simp at hLen)
  · obtain ⟨s, hS, hV⟩ := array_as_slice_eq
      (Array.make 15#usize [115#u8, 116#u8, 114#u8, 111#u8, 107#u8, 101#u8, 45#u8, 108#u8, 105#u8,
        110#u8, 101#u8, 106#u8, 111#u8, 105#u8, 110#u8])
    obtain ⟨b, hB, hP⟩ := bytes_eq_sound bytes s
    refine ⟨b, by simp [hS, hB], ?_⟩
    rw [hP, hV, Array.make_val]
    constructor
    · intro h; simp [h]
    · intro h
      have hLen : bytes.val.length = 15 := by omega
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (try exact h) <;> (rw [h] at hLen; simp at hLen)
  · refine ⟨false, rfl, ?_⟩
    constructor
    · intro h; cases h
    · intro h
      rcases h with h | h | h | h | h | h | h | h | h | h | h | h | h |
        h | h | h | h | h | h | h | h | h | h | h | h | h <;>
        (rw [h] at hLenVal; simp at hLenVal; simp_all)

end BuriKernel.Verification.SvgAllowlist
