import BuriKernel.Verification.HttpServeSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Local HTTP Server Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.http_serve.*`), which is called directly by
`cli/src/commands/serve.rs`:

1. `validate_decoded_path_sound`: if `validate_decoded_path` accepts a byte
   slice, the slice contains no `..` traversal segment and no `\0`, `\`, or `:`
   byte.
2. `sanitize_serve_path_no_traversal_or_nul`: if `sanitize_serve_path` returns
   `ok (some (decoded, last_has_dot))`, then `decoded` satisfies
   `SafeDecodedPathSpec` (no `..` segment, no `\`, no `\0`, no `:`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.http_serve
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.HttpServe

private theorem ok_inj {α : Type _} {a b : α} (h : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM h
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

/-- Loop invariant relating `PathScanState` to the prefix `bytes[0..idx)`. -/
private structure ScanInv (bytes : List Std.U8) (idx : Nat) (st : PathScanState) : Prop where
  idx_le : idx ≤ bytes.length
  seg_le : st.seg_len.val ≤ idx
  seg_start_boundary :
    idx - st.seg_len.val = 0 ∨
    ∃ (hPrev : idx - st.seg_len.val - 1 < bytes.length),
      (bytes[idx - st.seg_len.val - 1]'hPrev).val = 47
  seg_no_slash :
    ∀ k (hIn : k < bytes.length), idx - st.seg_len.val ≤ k → k < idx →
      (bytes[k]'hIn).val ≠ 47
  seg_all_dots_iff :
    st.seg_all_dots = true ↔
      (∀ k (hIn : k < bytes.length), idx - st.seg_len.val ≤ k → k < idx →
        (bytes[k]'hIn).val = 46)
  safe_no_forbidden :
    st.safe = true →
      ∀ pos (hIn : pos < bytes.length), pos < idx →
        ¬ IsForbiddenPathByte (bytes[pos]'hIn).val
  safe_no_closed_dotdot :
    st.safe = true →
      ∀ i (h1 : i + 1 < bytes.length), i + 2 ≤ idx →
        (bytes[i]'(by omega)).val = 46 →
        (bytes[i + 1]'h1).val = 46 →
        (i = 0 ∨ ∃ (hPrev : i - 1 < bytes.length), (bytes[i - 1]'hPrev).val = 47) →
        (∃ (hNext : i + 2 < bytes.length), i + 2 < idx ∧ (bytes[i + 2]'hNext).val = 47) →
        False

private theorem finish_segment_monotone (st : PathScanState) :
    ∃ st' : PathScanState,
      finish_segment st = ok st' ∧
      st'.seg_len.val = 0 ∧
      st'.seg_all_dots = true ∧
      (st'.safe = true → st.safe = true ∧ ¬ (st.seg_len.val = 2 ∧ st.seg_all_dots = true)) := by
  unfold finish_segment
  by_cases hDD : (st.seg_len = 2#usize) && st.seg_all_dots
  · simp only [hDD, ↓reduceIte]
    refine ⟨_, rfl, by dsimp only; decide, rfl, ?_⟩
    intro hFalse; cases hFalse
  · have hNotDD : ¬ (st.seg_len.val = 2 ∧ st.seg_all_dots = true) := by
      intro ⟨hLen, hDots⟩
      have h2 : st.seg_len = 2#usize := by
        apply UScalar.eq_of_val_eq
        have h2v : (2#usize : Std.Usize).val = 2 := by decide
        omega
      simp [h2, hDots] at hDD
    by_cases hUpd : (st.seg_len > 0#usize) && (¬ ((st.seg_len = 1#usize) && st.seg_all_dots))
    · simp only [hDD, hUpd, ↓reduceIte]
      refine ⟨_, rfl, by dsimp only; decide, rfl, ?_⟩
      intro hSafe; exact ⟨hSafe, hNotDD⟩
    · simp only [hDD, hUpd]
      refine ⟨_, rfl, by dsimp only; decide, rfl, ?_⟩
      intro hSafe; exact ⟨hSafe, hNotDD⟩

private theorem step_path_byte_preserves_inv
    (bytes : Slice Std.U8) (idx : Std.Usize) (st : PathScanState)
    (hIn : idx.val < bytes.val.length)
    (hInv : ScanInv bytes.val idx.val st) :
    ∃ st' : PathScanState,
      step_path_byte st (bytes.val[idx.val]'hIn) = ok st' ∧
      ScanInv bytes.val (idx.val + 1) st' := by
  have hLenMax : bytes.val.length ≤ Usize.max := bytes.property
  have hByte0 : (0#u8 : Std.U8).val = 0 := by decide
  have hByte46 : (46#u8 : Std.U8).val = 46 := by decide
  have hByte47 : (47#u8 : Std.U8).val = 47 := by decide
  have hByte58 : (58#u8 : Std.U8).val = 58 := by decide
  have hByte92 : (92#u8 : Std.U8).val = 92 := by decide
  set b := bytes.val[idx.val]'hIn
  unfold step_path_byte
  by_cases hSlash : b = 47#u8
  · have hSlashVal : b.val = 47 := by rw [hSlash]; exact hByte47
    simp only [hSlash, ↓reduceIte]
    let stMid : PathScanState :=
      { st with
        safe := (st.safe && (¬ (((47#u8 = 0#u8) || (47#u8 = 92#u8)) || (47#u8 = 58#u8)))) }
    obtain ⟨st', hFin, hSeg0, hAllDots, hSafeFin⟩ := finish_segment_monotone stMid
    refine ⟨st', hFin, ?_⟩
    refine
      { idx_le := by omega
        seg_le := by omega
        seg_start_boundary := by
          right
          refine ⟨by omega, ?_⟩
          have hSub : idx.val + 1 - st'.seg_len.val - 1 = idx.val := by omega
          simpa [hSub] using hSlashVal
        seg_no_slash := by intro k _ hLo hHi; omega
        seg_all_dots_iff := by
          constructor
          · intro _ k _ hLo hHi; omega
          · intro _; exact hAllDots
        safe_no_forbidden := by
          intro hSafe pos hPosIn hPosLt
          have hMidSafe := (hSafeFin hSafe).1
          have hStSafe : st.safe = true := by
            simp only [stMid, Bool.and_eq_true] at hMidSafe
            exact hMidSafe.1
          by_cases hLt : pos < idx.val
          · exact hInv.safe_no_forbidden hStSafe pos hPosIn hLt
          · have hEq : pos = idx.val := by omega
            subst hEq
            change ¬ IsForbiddenPathByte b.val
            unfold IsForbiddenPathByte
            omega
        safe_no_closed_dotdot := by
          intro hSafe i h1 hI2 hD0 hD1 hLeft ⟨hNextIn, hNextLt, hNextSlash⟩
          have ⟨hMidSafe, hNotDD⟩ := hSafeFin hSafe
          have hStSafe : st.safe = true := by
            simp only [stMid, Bool.and_eq_true] at hMidSafe
            exact hMidSafe.1
          by_cases hPrevClosed : i + 2 < idx.val
          · exact hInv.safe_no_closed_dotdot hStSafe i h1 (by omega) hD0 hD1 hLeft
              ⟨hNextIn, hPrevClosed, hNextSlash⟩
          · have hEnd : i + 2 = idx.val := by omega
            have hStartEq : idx.val - st.seg_len.val = i := by
              have hLe : idx.val - st.seg_len.val ≤ i := by
                by_contra hGt
                have hGt' : i < idx.val - st.seg_len.val := by omega
                rcases hInv.seg_start_boundary with hZero | ⟨hPrevB, hSlashB⟩
                · omega
                · have hPos : idx.val - st.seg_len.val - 1 = i ∨
                              idx.val - st.seg_len.val - 1 = i + 1 := by omega
                  rcases hPos with hEq0 | hEq1
                  · have : (bytes.val[i]'(by omega)).val = 47 := by
                      simpa [hEq0] using hSlashB
                    omega
                  · have : (bytes.val[i + 1]'h1).val = 47 := by
                      simpa [hEq1] using hSlashB
                    omega
              have hGe : i ≤ idx.val - st.seg_len.val := by
                by_contra hLt
                rcases hLeft with hI0 | ⟨hPrevI, hSlashI⟩
                · omega
                · have hNotSlash := hInv.seg_no_slash (i - 1) hPrevI (by omega) (by omega)
                  exact hNotSlash hSlashI
              omega
            have hSegLe := hInv.seg_le
            have hSegLen2 : st.seg_len.val = 2 := by omega
            have hAllDotsTrue : st.seg_all_dots = true := by
              rw [hInv.seg_all_dots_iff]
              intro k hkIn hkLo hkHi
              have hCases : k = i ∨ k = i + 1 := by omega
              rcases hCases with rfl | rfl
              · exact hD0
              · exact hD1
            exact hNotDD ⟨hSegLen2, hAllDotsTrue⟩ }
  · have hNotSlashVal : b.val ≠ 47 := by
      intro hEq
      apply hSlash
      apply UScalar.eq_of_val_eq
      rw [hByte47]; exact hEq
    simp only [hSlash, ↓reduceIte]
    have hSegLtMax : st.seg_len.val < Usize.max := by
      have := hInv.seg_le; omega
    have hNextLenVal : (UScalar.saturating_add st.seg_len 1#usize).val = st.seg_len.val + 1 :=
      saturating_add_one_val st.seg_len hSegLtMax
    rw [saturating_add_usize_eq, bind_ok]
    refine ⟨_, rfl, ?_⟩
    have hStartEq :
        idx.val + 1 - (UScalar.saturating_add st.seg_len 1#usize).val = idx.val - st.seg_len.val := by
      omega
    refine
      { idx_le := by omega
        seg_le := by dsimp only; have := hInv.seg_le; omega
        seg_start_boundary := by
          dsimp only
          rw [hStartEq]
          exact hInv.seg_start_boundary
        seg_no_slash := by
          intro k hkIn hkLo hkHi
          dsimp only at hkLo
          rw [hStartEq] at hkLo
          by_cases hLt : k < idx.val
          · exact hInv.seg_no_slash k hkIn hkLo hLt
          · have hEq : k = idx.val := by omega
            subst hEq
            exact hNotSlashVal
        seg_all_dots_iff := by
          dsimp only
          rw [hStartEq]
          simp only [Bool.and_eq_true, decide_eq_true_eq]
          constructor
          · intro ⟨hPrevDots, hBDot⟩ k hkIn hkLo hkHi
            by_cases hLt : k < idx.val
            · exact (hInv.seg_all_dots_iff.mp hPrevDots) k hkIn hkLo hLt
            · have hEq : k = idx.val := by omega
              subst hEq
              change b.val = 46
              rw [hBDot]; exact hByte46
          · intro hAll
            constructor
            · rw [hInv.seg_all_dots_iff]
              intro k hkIn hkLo hkHi
              exact hAll k hkIn hkLo (by omega)
            · apply UScalar.eq_of_val_eq
              rw [hByte46]
              exact hAll idx.val hIn (by omega) (by omega)
        safe_no_forbidden := by
          intro hSafe pos hPosIn hPosLt
          dsimp only at hSafe
          simp only [Bool.and_eq_true, decide_eq_true_eq, Bool.or_eq_true] at hSafe
          rcases hSafe with ⟨hStSafe, hNotForb⟩
          by_cases hLt : pos < idx.val
          · exact hInv.safe_no_forbidden hStSafe pos hPosIn hLt
          · have hEq : pos = idx.val := by omega
            subst hEq
            change ¬ IsForbiddenPathByte b.val
            intro hForb
            apply hNotForb
            rcases hForb with h0 | h92 | h58
            · left; left; apply UScalar.eq_of_val_eq; rw [hByte0]; exact h0
            · left; right; apply UScalar.eq_of_val_eq; rw [hByte92]; exact h92
            · right; apply UScalar.eq_of_val_eq; rw [hByte58]; exact h58
        safe_no_closed_dotdot := by
          intro hSafe i h1 hI2 hD0 hD1 hLeft ⟨hNextIn, hNextLt, hNextSlash⟩
          simp only [Bool.and_eq_true] at hSafe
          have hStSafe : st.safe = true := hSafe.1
          by_cases hPrev : i + 2 < idx.val
          · exact hInv.safe_no_closed_dotdot hStSafe i h1 (by omega) hD0 hD1 hLeft
              ⟨hNextIn, hPrev, hNextSlash⟩
          · have hEq : i + 2 = idx.val := by omega
            have : b.val = 47 := by simpa [b, hEq] using hNextSlash
            exact hNotSlashVal this }

private theorem validate_decoded_path_loop_inv (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (st : PathScanState),
      bytes.val.length - idx.val = remaining →
      ScanInv bytes.val idx.val st →
      ∃ finalSt : PathScanState,
        validate_decoded_path_loop idx bytes st = ok finalSt ∧
        ScanInv bytes.val bytes.val.length finalSt := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx st hRem hInv
    unfold validate_decoded_path_loop
    rw [loop]
    unfold validate_decoded_path_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hIn, _⟩ | ⟨hGe, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      dsimp only
      rw [bind_ok]
      have hEq : idx.val = bytes.val.length := by have := hInv.idx_le; omega
      refine ⟨st, rfl, ?_⟩
      simpa [hEq] using hInv
  | succ rem ih =>
    intro idx st hRem hInv
    unfold validate_decoded_path_loop
    rw [loop]
    unfold validate_decoded_path_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hIn, hGet⟩ | ⟨hGe, _⟩
    · rw [hGet, bind_ok]
      dsimp only
      obtain ⟨st1, hStep, hInv1⟩ := step_path_byte_preserves_inv bytes idx st hIn hInv
      rw [hStep, bind_ok]
      have hLenMax : bytes.val.length ≤ Usize.max := bytes.property
      have hIdx1Val : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
        saturating_add_one_val idx (by omega)
      rw [saturating_add_usize_eq, bind_ok, bind_ok]
      dsimp only
      have hInv1' : ScanInv bytes.val (UScalar.saturating_add idx 1#usize).val st1 := by
        simpa [hIdx1Val] using hInv1
      exact ih (UScalar.saturating_add idx 1#usize) st1 (by omega) hInv1'
    · omega

/-- Soundness of Hax-extracted `http_serve.validate_decoded_path`:
    whenever it returns `ok (some last_has_dot)`, the byte slice has no
    forbidden byte (`\0`, `\`, `:`) and no `/`-delimited `..` segment. -/
theorem validate_decoded_path_sound
    (bytes : Slice Std.U8) (lastHasDot : Bool)
    (hOk : validate_decoded_path bytes = ok (core.option.Option.Some lastHasDot)) :
    SafeDecodedPathSpec bytes.val := by
  have hInitInv : ScanInv bytes.val 0
      { seg_len := 0#usize
        seg_all_dots := true
        seg_has_dot := false
        last_has_dot := false
        safe := true } :=
    { idx_le := Nat.zero_le _
      seg_le := by decide
      seg_start_boundary := Or.inl rfl
      seg_no_slash := by intro k _ _ hHi; omega
      seg_all_dots_iff := by
        constructor
        · intro _ k _ _ hHi; omega
        · intro _; rfl
      safe_no_forbidden := by intro _ pos _ hLt; omega
      safe_no_closed_dotdot := by intro _ i _ hLe; omega }
  obtain ⟨st, hLoop, hInvEnd⟩ :=
    validate_decoded_path_loop_inv bytes bytes.val.length 0#usize _ (by simp) hInitInv
  obtain ⟨finalSt, hFin, _, _, hSafeFin⟩ := finish_segment_monotone st
  unfold validate_decoded_path at hOk
  rw [hLoop, bind_ok, hFin, bind_ok] at hOk
  have hFinalSafe : finalSt.safe = true := by
    by_cases hS : finalSt.safe = true
    · exact hS
    · have hSf : finalSt.safe = false := by cases hB : finalSt.safe <;> simp_all
      simp [hSf] at hOk
  have ⟨hStSafe, hNotDD⟩ := hSafeFin hFinalSafe
  constructor
  · intro pos hPosIn
    exact hInvEnd.safe_no_forbidden hStSafe pos hPosIn hPosIn
  · intro ⟨i, h1, hD0, hD1, hLeft, hRight⟩
    rcases hRight with hAtEnd | ⟨hNextIn, hNextSlash⟩
    · have hStartEq : bytes.val.length - st.seg_len.val = i := by
        have hLe : bytes.val.length - st.seg_len.val ≤ i := by
          by_contra hGt
          rcases hInvEnd.seg_start_boundary with hZero | ⟨hPrevB, hSlashB⟩
          · omega
          · have hPos : bytes.val.length - st.seg_len.val - 1 = i ∨
                        bytes.val.length - st.seg_len.val - 1 = i + 1 := by omega
            rcases hPos with hEq0 | hEq1
            · have : (bytes.val[i]'(by omega)).val = 47 := by simpa [hEq0] using hSlashB
              omega
            · have : (bytes.val[i + 1]'h1).val = 47 := by simpa [hEq1] using hSlashB
              omega
        have hGe : i ≤ bytes.val.length - st.seg_len.val := by
          by_contra hLt
          rcases hLeft with hI0 | ⟨hPrevI, hSlashI⟩
          · omega
          · exact hInvEnd.seg_no_slash (i - 1) hPrevI (by omega) (by omega) hSlashI
        omega
      have hSegLe := hInvEnd.seg_le
      have hSegLen2 : st.seg_len.val = 2 := by omega
      have hAllDotsTrue : st.seg_all_dots = true := by
        rw [hInvEnd.seg_all_dots_iff]
        intro k hkIn hkLo hkHi
        have hCases : k = i ∨ k = i + 1 := by omega
        rcases hCases with rfl | rfl
        · exact hD0
        · exact hD1
      exact hNotDD ⟨hSegLen2, hAllDotsTrue⟩
    · exact hInvEnd.safe_no_closed_dotdot hStSafe i h1 (by omega) hD0 hD1 hLeft
        ⟨hNextIn, hNextIn, hNextSlash⟩

/-- End-to-end soundness of Hax-extracted `http_serve.sanitize_serve_path`:
    whenever `sanitize_serve_path` returns `ok (some (decoded, last_has_dot))`,
    the decoded path contains no `..` traversal segment, no `\`, no `\0`, and
    no `:`. -/
theorem sanitize_serve_path_no_traversal_or_nul
    (raw : Slice Std.U8) (decoded : alloc.vec.Vec Std.U8) (lastHasDot : Bool)
    (hOk : sanitize_serve_path raw = ok (core.option.Option.Some (decoded, lastHasDot))) :
    SafeDecodedPathSpec decoded.val := by
  unfold sanitize_serve_path at hOk
  obtain ⟨dec, _, hRest1⟩ := rustm_bind_eq_ok hOk
  obtain ⟨s, hDeref, hRest2⟩ := rustm_bind_eq_ok hRest1
  obtain ⟨o, hVal, hRest3⟩ := rustm_bind_eq_ok hRest2
  cases o with
  | none =>
    have hEq := ok_inj hRest3
    cases hEq
  | some dotFlag =>
    have hEq := ok_inj hRest3
    injection hEq with hPair
    injection hPair with hDecEq hDotEq
    subst hDecEq
    subst hDotEq
    have hSafeSlice : SafeDecodedPathSpec s.val := validate_decoded_path_sound s dotFlag hVal
    have hDerefEq : s.val = dec.val := by
      simp only [alloc.vec.Vec.Insts.CoreOpsDerefDerefSlice.deref,
        alloc.vec.Vec.as_slice] at hDeref
      have hS := ok_inj hDeref
      rw [← hS]
    simpa [hDerefEq] using hSafeSlice

end BuriKernel.Verification.HttpServe
