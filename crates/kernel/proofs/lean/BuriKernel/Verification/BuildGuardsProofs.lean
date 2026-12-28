import BuriKernel.Verification.BuildGuardsSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Build-Guards Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.build_guards.*`), which is called directly by
`cli/src/build/{tools,generators}.rs`:

1. `enter_doc_depth_bounded`: `enter_doc_depth depth maxDepth = ok (some next)`
   implies `next = depth + 1 ∧ next ≤ maxDepth`, and `maxDepth ≤ depth` always
   returns `ok none`.
2. `plain_anchors_sound`: whenever `plain_anchors bytes = ok (some len)`,
   `1 ≤ len ≤ bytes.length` and `bytes[len - 1] = b']'`, with strict cursor
   progress on every loop iteration.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.build_guards
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.BuildGuards

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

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

/-- **Tool Doc Recursion-Depth Guard Theorem**: `enter_doc_depth` strictly
    increments `depth` up to `maxDepth`, and rejects (`ok none`) whenever
    `depth ≥ maxDepth`. -/
theorem enter_doc_depth_bounded (depth maxDepth : Std.Usize) :
    (∀ next : Std.Usize,
      enter_doc_depth depth maxDepth = ok (some next) →
      next.val = depth.val + 1 ∧ next.val ≤ maxDepth.val) ∧
    (maxDepth.val ≤ depth.val →
      enter_doc_depth depth maxDepth = ok none) := by
  constructor
  · intro next hEq
    unfold enter_doc_depth at hEq
    by_cases hLt : depth < maxDepth
    · have hLtVal : depth.val < maxDepth.val := by simpa [UScalar.lt_equiv] using hLt
      simp only [hLt, ↓reduceIte] at hEq
      unfold core.num.Usize.checked_add core.num.Usize.overflowing_add
        rust_primitives.arithmetic.overflowing_add_usize at hEq
      rw [bind_ok] at hEq
      have hSpec := UScalar.overflowing_add_eq depth 1#usize
      dsimp only at hSpec
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      have hNotOv : ¬ (depth.val + (1#usize : Std.Usize).val > UScalar.max .Usize) := by
        have hMaxLt := maxDepth.hBounds
        have hMaxEq : UScalar.max .Usize = 2 ^ UScalarTy.Usize.numBits - 1 := by
          rcases System.Platform.numBits_eq with hBits | hBits <;>
            simp [UScalar.max, UScalarTy.numBits, hBits]
        omega
      simp only [hNotOv, ↓reduceIte] at hSpec
      rcases hSpec with ⟨hFst, hSnd⟩
      have hRes :
          (if (UScalar.overflowing_add depth 1#usize).2 = true then ok none
           else ok (some (UScalar.overflowing_add depth 1#usize).1)) = ok (some next) := hEq
      rw [hSnd] at hRes
      simp only [Bool.false_eq_true, ↓reduceIte] at hRes
      have hNextEq := Option.some.inj (ok_val_inj hRes)
      subst hNextEq
      omega
    · simp only [hLt, ↓reduceIte] at hEq
      cases ok_val_inj hEq
  · intro hGe
    unfold enter_doc_depth
    have hNotLt : ¬ (depth < maxDepth) := by
      simp only [UScalar.lt_equiv]
      omega
    simp [hNotLt]

private theorem saturating_add_usize_ge (x y : Std.Usize) :
    x.val ≤ (UScalar.saturating_add x y).val := by
  have hXLe : x.val ≤ UScalar.max .Usize := by
    have hB := x.hBounds
    have hMaxEq : UScalar.max .Usize = 2 ^ UScalarTy.Usize.numBits - 1 := by
      rcases System.Platform.numBits_eq with hBits | hBits <;>
        simp [UScalar.max, UScalarTy.numBits, hBits]
    omega
  change x.val ≤ (BitVec.ofNat UScalarTy.Usize.numBits
    (min (UScalar.max UScalarTy.Usize) (x.val + y.val))).toNat
  rw [BitVec.toNat_ofNat]
  have hMaxLt : UScalar.max UScalarTy.Usize < 2 ^ UScalarTy.Usize.numBits := by
    rcases System.Platform.numBits_eq with hBits | hBits <;>
      simp [UScalar.max, UScalarTy.numBits, hBits]
  have hMinLt : min (UScalar.max UScalarTy.Usize) (x.val + y.val) < 2 ^ UScalarTy.Usize.numBits :=
    Nat.lt_of_le_of_lt (Nat.min_le_left _ _) hMaxLt
  rw [Nat.mod_eq_of_lt hMinLt]
  exact Nat.le_min.mpr ⟨hXLe, Nat.le_add_right _ _⟩

private theorem match_byte_monotone (bytes : Slice Std.U8) (pos : Std.Usize) (expected : Std.U8)
    (endPos : Std.Usize) (matched : Bool)
    (hOk : match_byte bytes pos expected = ok (endPos, matched)) :
    pos.val ≤ endPos.val := by
  unfold match_byte at hOk
  rw [saturating_add_usize_eq, bind_ok] at hOk
  rcases slice_get_cases bytes pos with ⟨_, hGet⟩ | ⟨_, hGet⟩
  · rw [hGet, bind_ok] at hOk
    have hEq := (Prod.mk.inj (ok_val_inj hOk)).1
    rw [← hEq]
    exact saturating_add_usize_ge pos 1#usize
  · rw [hGet, bind_ok] at hOk
    have hEq := (Prod.mk.inj (ok_val_inj hOk)).1
    rw [← hEq]
    exact saturating_add_usize_ge pos 1#usize

private theorem match_literal_monotone (bytes : Slice Std.U8) (pos : Std.Usize) (lit : Slice Std.U8)
    (endPos : Std.Usize) (matched : Bool)
    (hOk : match_literal bytes pos lit = ok (endPos, matched)) :
    pos.val ≤ endPos.val := by
  unfold match_literal at hOk
  obtain ⟨_, _, hAfter⟩ := rustm_bind_eq_ok hOk
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hAfter
  rw [bind_ok, saturating_add_usize_eq, bind_ok] at hAfter
  have hEq := (Prod.mk.inj (ok_val_inj hAfter)).1
  rw [← hEq]
  exact saturating_add_usize_ge pos (Slice.len lit)

private theorem scan_digits_monotone (bytes : Slice Std.U8) (pos : Std.Usize)
    (endPos : Std.Usize) (matched : Bool)
    (hOk : scan_digits bytes pos = ok (endPos, matched)) :
    pos.val ≤ endPos.val := by
  unfold scan_digits at hOk
  obtain ⟨count, _, hAfter⟩ := rustm_bind_eq_ok hOk
  rw [saturating_add_usize_eq, bind_ok] at hAfter
  have hEq := (Prod.mk.inj (ok_val_inj hAfter)).1
  rw [← hEq]
  exact saturating_add_usize_ge pos count

private theorem scan_unescaped_loop_monotone (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (pos endPos : Std.Usize) (matched : Bool),
      bytes.val.length - pos.val = remaining →
      scan_unescaped_loop pos bytes = ok (endPos, matched) →
      pos.val ≤ endPos.val := by
  intro remaining
  induction remaining with
  | zero =>
    intro pos endPos matched hRem hOk
    unfold scan_unescaped_loop at hOk
    rw [loop] at hOk
    unfold scan_unescaped_loop.body at hOk
    rcases slice_get_cases bytes pos with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok] at hOk
      dsimp only at hOk
      rw [bind_ok] at hOk
      have hEq : pos = endPos := (Prod.mk.inj (ok_val_inj hOk)).1
      subst hEq
      exact Nat.le_refl _
  | succ rem ih =>
    intro pos endPos matched hRem hOk
    unfold scan_unescaped_loop at hOk
    rw [loop] at hOk
    rcases slice_get_cases bytes pos with ⟨hIn, hGet⟩ | ⟨hOut, _⟩
    · set b : Std.U8 := bytes.val[pos.val]'hIn
      by_cases hStop : (decide (b = 34#u8) || decide (b = 92#u8)) = true
      · have hBody : scan_unescaped_loop.body bytes pos = ok (ControlFlow.done (pos, decide (b = 34#u8))) := by
          unfold scan_unescaped_loop.body
          rw [hGet, bind_ok]
          dsimp only
          simp only [hStop, ↓reduceIte]
        rw [hBody, bind_ok] at hOk
        have hEq : pos = endPos := (Prod.mk.inj (ok_val_inj hOk)).1
        subst hEq
        exact Nat.le_refl _
      · set nextPos : Std.Usize := UScalar.saturating_add pos 1#usize
        have hBody : scan_unescaped_loop.body bytes pos = ok (ControlFlow.cont nextPos) := by
          unfold scan_unescaped_loop.body
          rw [hGet, bind_ok]
          dsimp only
          simp only [hStop, Bool.false_eq_true, ↓reduceIte, saturating_add_usize_eq, bind_ok]
          rfl
        rw [hBody, bind_ok] at hOk
        have hPosMax : pos.val < Usize.max := by
          have hLenLe := bytes.property
          omega
        have hNextVal : nextPos.val = pos.val + 1 := saturating_add_one_val pos hPosMax
        have hRec := ih nextPos endPos matched (by omega) hOk
        omega
    · omega

private theorem plain_anchor_monotone (bytes : Slice Std.U8) (pos endPos : Std.Usize)
    (matched : Bool)
    (hOk : plain_anchor bytes pos = ok (endPos, matched)) :
    pos.val ≤ endPos.val := by
  unfold plain_anchor at hOk
  obtain ⟨_, _, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at1, _⟩, h1, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at2, _⟩, h2, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨_, _, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at3, _⟩, h3, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at4, _⟩, h4, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨_, _, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at5, _⟩, h5, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at6, _⟩, h6, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨_, _, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at7, _⟩, h7, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at8, _⟩, h8, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at9, _⟩, h9, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at10, _⟩, h10, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at11, _⟩, h11, hOk⟩ := rustm_bind_eq_ok hOk
  obtain ⟨⟨at12, _⟩, h12, hOk⟩ := rustm_bind_eq_ok hOk
  have hEndEq : at12 = endPos := (Prod.mk.inj (ok_val_inj hOk)).1
  have m1 := match_literal_monotone bytes pos _ at1 _ h1
  have m2 := scan_digits_monotone bytes at1 at2 _ h2
  have m3 := match_literal_monotone bytes at2 _ at3 _ h3
  have m4 := scan_digits_monotone bytes at3 at4 _ h4
  have m5 := match_literal_monotone bytes at4 _ at5 _ h5
  have m6 := scan_unescaped_loop_monotone bytes (bytes.val.length - at5.val) at5 at6 _ rfl h6
  have m7 := match_literal_monotone bytes at6 _ at7 _ h7
  have m8 := scan_digits_monotone bytes at7 at8 _ h8
  have m9 := match_literal_monotone bytes at8 _ at9 _ h9
  have m10 := scan_digits_monotone bytes at9 at10 _ h10
  have m11 := match_byte_monotone bytes at10 _ at11 _ h11
  have m12 := match_byte_monotone bytes at11 _ at12 _ h12
  subst hEndEq
  omega

private theorem plain_anchors_loop_body_spec
    (bytes : Slice Std.U8) (cursor : Std.Usize) (before : Std.U8)
    (cf : ControlFlow (Std.Usize × Std.U8) (Option Std.Usize)) :
    plain_anchors_loop.body bytes cursor before = ok cf →
    match cf with
    | ControlFlow.done (some len) => PlainAnchorsSpanValid bytes.val len.val
    | ControlFlow.done none => True
    | ControlFlow.cont (nextCursor, _) =>
        cursor.val < bytes.val.length ∧ cursor.val < nextCursor.val := by
  intro hBody
  unfold plain_anchors_loop.body at hBody
  rcases slice_get_cases bytes cursor with ⟨hIn0, hGet0⟩ | ⟨_, hGet0⟩
  · rw [hGet0, bind_ok] at hBody
    dsimp only at hBody
    set b0 : Std.U8 := bytes.val[cursor.val]'hIn0
    by_cases hBefore : b0 = before
    · simp only [hBefore, ↓reduceIte] at hBody
      rw [saturating_add_usize_eq, bind_ok] at hBody
      set afterBefore : Std.Usize := UScalar.saturating_add cursor 1#usize
      have hCursorMax : cursor.val < Usize.max := by
        have hLenLe := bytes.property
        omega
      have hAfterVal : afterBefore.val = cursor.val + 1 := saturating_add_one_val cursor hCursorMax
      obtain ⟨⟨endPos, isPlain⟩, hAnchor, hBody1⟩ := rustm_bind_eq_ok hBody
      have hAnchorMono := plain_anchor_monotone bytes afterBefore endPos isPlain hAnchor
      cases isPlain with
      | false =>
        have hCf := ok_val_inj (by simpa using hBody1)
        subst hCf
        trivial
      | true =>
        have hBody2 : (do
            let o1 ← core.slice.Slice.get (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8)
              bytes endPos
            match o1 with
            | core.option.Option.None => ok (ControlFlow.done core.option.Option.None)
            | core.option.Option.Some b1 =>
              if b1 = 93#u8
              then do
                let i1 ← core.num.Usize.saturating_add endPos 1#usize
                ok (ControlFlow.done (core.option.Option.Some i1))
              else ok (ControlFlow.cont (endPos, 44#u8))) = ok cf := by
          exact hBody1
        rcases slice_get_cases bytes endPos with ⟨hIn1, hGet1⟩ | ⟨_, hGet1⟩
        · rw [hGet1, bind_ok] at hBody2
          dsimp only at hBody2
          set b1 : Std.U8 := bytes.val[endPos.val]'hIn1
          by_cases hClose : b1 = 93#u8
          · simp only [hClose, ↓reduceIte] at hBody2
            rw [saturating_add_usize_eq, bind_ok] at hBody2
            have hCf := ok_val_inj hBody2
            subst hCf
            set total : Std.Usize := UScalar.saturating_add endPos 1#usize
            have hEndMax : endPos.val < Usize.max := by
              have hLenLe := bytes.property
              omega
            have hTotalVal : total.val = endPos.val + 1 := saturating_add_one_val endPos hEndMax
            refine ⟨by omega, by omega, by omega, ?_⟩
            have hSub : total.val - 1 = endPos.val := by omega
            simpa [b1, hSub] using hClose
          · simp only [hClose, ↓reduceIte] at hBody2
            have hCf := ok_val_inj hBody2
            subst hCf
            exact ⟨hIn0, by omega⟩
        · rw [hGet1, bind_ok] at hBody2
          dsimp only at hBody2
          have hCf := ok_val_inj hBody2
          subst hCf
          trivial
    · simp only [hBefore, ↓reduceIte] at hBody
      have hCf := ok_val_inj hBody
      subst hCf
      trivial
  · rw [hGet0, bind_ok] at hBody
    dsimp only at hBody
    have hCf := ok_val_inj hBody
    subst hCf
    trivial

private theorem plain_anchors_loop_sound (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (cursor : Std.Usize) (before : Std.U8) (len : Std.Usize),
      bytes.val.length - cursor.val = remaining →
      plain_anchors_loop cursor bytes before = ok (some len) →
      PlainAnchorsSpanValid bytes.val len.val := by
  intro remaining
  induction remaining using Nat.strong_induction_on with
  | h rem ih =>
    intro cursor before len hRem hOk
    unfold plain_anchors_loop at hOk
    rw [loop] at hOk
    obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hOk
    have hSpec := plain_anchors_loop_body_spec bytes cursor before cf hBody
    cases cf with
    | done res =>
      have hResEq : res = some len := ok_val_inj hAfter
      subst hResEq
      exact hSpec
    | cont nextState =>
      rcases nextState with ⟨nextCursor, nextBefore⟩
      have ⟨hCursorLt, hStep⟩ := hSpec
      have hStrict : bytes.val.length - nextCursor.val < rem := by omega
      exact ih (bytes.val.length - nextCursor.val) hStrict nextCursor nextBefore len rfl hAfter

/-- **Plain Anchors Scanner Soundness Theorem**: whenever Hax-extracted
    `build_guards.plain_anchors` returns `ok (some len)`, `1 ≤ len ≤ bytes.length`
    and `bytes[len - 1] = b']'`, with strict cursor progress on every loop
    iteration. -/
theorem plain_anchors_sound (bytes : Slice Std.U8) (len : Std.Usize)
    (hOk : plain_anchors bytes = ok (some len)) :
    PlainAnchorsSpanValid bytes.val len.val :=
  plain_anchors_loop_sound bytes bytes.val.length 0#usize 91#u8 len
    (by
      have h0 : (0#usize : Std.Usize).val = 0 := by decide
      omega)
    hOk

end BuriKernel.Verification.BuildGuards
