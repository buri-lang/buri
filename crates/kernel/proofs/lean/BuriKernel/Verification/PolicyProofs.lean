import BuriKernel.Verification.PolicySpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Policy & Reachability Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.policy.*`), which is called directly by
`crates/project/src/build/workspace.rs` and `cli/src/build/workspace.rs`:

1. `pattern_matches_exact_sound`: `pattern_matches_exact pat pkg = ok true ↔ pat.val = pkg.val`.
2. `package_prefix_matches_sound`: `package_prefix_matches pre path = ok true ↔ PackagePrefixSpec pre.val path.val`.
3. `pattern_matches_recursive_coherent`: empty prefix matches everything
   (including empty), non-empty prefix matches iff equal or followed by `'/'`
   (and never matches `"app2"` for prefix `"app"`).
4. `check_pkg_reach_app_isolation`: `Shared` (and `Test`) never reach `App`,
   and distinct `App`s never reach each other.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.policy
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.Policy

private theorem ok_bool_inj {lhs rhs : Bool}
    (hEq : (ok lhs : RustM Bool) = ok rhs) :
    lhs = rhs := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem slice_get_some (s : Slice Std.U8) (idx : Std.Usize)
    (hIn : idx.val < s.val.length) :
    core.slice.Slice.get
      (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) s idx =
      ok (some (s.val[idx.val]'hIn)) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hLt : idx < Slice.len s := by simpa [Slice.len] using hIn
  have hG : s[idx]? = some (s.val[idx.val]'hIn) := by
    change s.val[idx.val]? = some (s.val[idx.val]'hIn)
    exact List.getElem?_eq_getElem hIn
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]

private theorem slice_get_none (s : Slice Std.U8) (idx : Std.Usize)
    (hOut : s.val.length ≤ idx.val) :
    core.slice.Slice.get
      (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) s idx = ok none := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hNotLt : ¬ (idx < Slice.len s) := by simpa [Slice.len] using hOut
  simp only [hNotLt, ↓reduceIte]

private theorem byte_at_eq_in_bounds (rhs : Slice Std.U8) (idx : Std.Usize)
    (expected : Std.U8) (hIn : idx.val < rhs.val.length) :
    byte_at_eq rhs idx expected = ok (decide (expected = rhs.val[idx.val]'hIn)) := by
  unfold byte_at_eq
  rw [slice_get_some rhs idx hIn, bind_ok]

private theorem byte_at_eq_out_of_bounds (rhs : Slice Std.U8) (idx : Std.Usize)
    (expected : Std.U8) (hOut : rhs.val.length ≤ idx.val) :
    byte_at_eq rhs idx expected = ok false := by
  unfold byte_at_eq
  rw [slice_get_none rhs idx hOut, bind_ok]

private theorem bytes_prefix_eq_loop_spec (pre path : Slice Std.U8)
    (hLen : pre.val.length ≤ path.val.length) :
    ∀ (rem : Nat) (idx : Std.Usize) (matched : Bool),
      pre.val.length - idx.val = rem →
      ∃ res : Bool,
        bytes_prefix_eq_loop idx pre path matched = ok res ∧
        (res = true ↔
          matched = true ∧
          ∀ (i : Nat) (hPre : i < pre.val.length) (hPath : i < path.val.length),
            idx.val ≤ i → pre.val[i]'hPre = path.val[i]'hPath) := by
  intro rem
  induction rem with
  | zero =>
    intro idx matched hRem
    unfold bytes_prefix_eq_loop
    rw [loop]
    unfold bytes_prefix_eq_loop.body
    dsimp only
    rw [slice_get_none pre idx (by omega), bind_ok]
    simp only [bind_ok]
    refine ⟨matched, rfl, ?_⟩
    constructor
    · intro hM
      exact ⟨hM, fun i hPre _ hGe => by omega⟩
    · intro ⟨hM, _⟩
      exact hM
  | succ prevRem ih =>
    intro idx matched hRem
    have hInPre : idx.val < pre.val.length := by omega
    have hInPath : idx.val < path.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := pre.property; omega
    have hNextVal := saturating_add_one_val idx hIdxLtMax
    unfold bytes_prefix_eq_loop
    rw [loop]
    unfold bytes_prefix_eq_loop.body
    dsimp only
    rw [slice_get_some pre idx hInPre, bind_ok]
    dsimp only
    rw [byte_at_eq_in_bounds path idx (pre.val[idx.val]'hInPre) hInPath, bind_ok]
    rw [saturating_add_usize_eq, bind_ok, bind_ok]
    obtain ⟨res, hLoop, hIff⟩ :=
      ih (UScalar.saturating_add idx 1#usize)
        (matched && decide (pre.val[idx.val]'hInPre = path.val[idx.val]'hInPath))
        (by omega)
    refine ⟨res, hLoop, ?_⟩
    rw [hIff]
    constructor
    · intro ⟨hAnd, hTail⟩
      simp only [Bool.and_eq_true, decide_eq_true_eq] at hAnd
      refine ⟨hAnd.1, fun i hPre hPath hGe => ?_⟩
      by_cases hEq : i = idx.val
      · subst hEq
        exact hAnd.2
      · exact hTail i hPre hPath (by omega)
    · intro ⟨hM, hAll⟩
      refine ⟨?_, fun i hPre hPath hGe => hAll i hPre hPath (by omega)⟩
      simp only [Bool.and_eq_true, decide_eq_true_eq]
      exact ⟨hM, hAll idx.val hInPre hInPath (by omega)⟩

private theorem bytes_prefix_eq_spec (pre path : Slice Std.U8) :
    ∃ res : Bool,
      bytes_prefix_eq pre path = ok res ∧
      (res = true ↔ BytesPrefixSpec pre.val path.val) := by
  unfold bytes_prefix_eq core.slice.Slice.len rust_primitives.slice.slice_length
  simp only [bind_ok]
  by_cases hGt : pre.val.length > path.val.length
  · have hCond : pre.len > path.len := by simpa [Slice.len] using hGt
    simp only [hCond, ↓reduceIte]
    refine ⟨false, rfl, ?_⟩
    constructor
    · intro h; cases h
    · intro ⟨hLe, _⟩; omega
  · have hNotCond : ¬ (pre.len > path.len) := by simpa [Slice.len] using hGt
    simp only [hNotCond, ↓reduceIte]
    obtain ⟨res, hLoop, hIff⟩ :=
      bytes_prefix_eq_loop_spec pre path (by omega) pre.val.length 0#usize true (by simp)
    refine ⟨res, hLoop, ?_⟩
    rw [hIff]
    unfold BytesPrefixSpec
    constructor
    · intro ⟨_, hAll⟩
      exact ⟨by omega, fun i hPre hPath => hAll i hPre hPath (by simp)⟩
    · intro ⟨_, hAll⟩
      exact ⟨rfl, fun i hPre hPath _ => hAll i hPre hPath⟩

/-- **Exact Pattern Soundness**: `pattern_matches_exact pat pkg = ok true` iff
    the two byte slices are equal. -/
theorem pattern_matches_exact_sound (pat pkg : Slice Std.U8) :
    pattern_matches_exact pat pkg = ok true ↔ pat.val = pkg.val := by
  unfold pattern_matches_exact core.slice.Slice.len rust_primitives.slice.slice_length
  simp only [bind_ok]
  by_cases hNe : pat.val.length ≠ pkg.val.length
  · have hCond : pat.len ≠ pkg.len := by
      intro hEq
      have hVal := congrArg UScalar.val hEq
      simp [Slice.len] at hVal
      exact hNe hVal
    simp only [hCond, ↓reduceIte]
    constructor
    · intro h
      have hF := ok_bool_inj h
      cases hF
    · intro hEq
      exact absurd (congrArg List.length hEq) hNe
  · have hLenEq : pat.val.length = pkg.val.length := Classical.byContradiction hNe
    have hSliceLenEq : pat.len = pkg.len := by
      apply UScalar.eq_of_val_eq
      simp [Slice.len, hLenEq]
    simp only [hSliceLenEq, ↓reduceIte]
    obtain ⟨res, hPref, hIff⟩ := bytes_prefix_eq_spec pat pkg
    rw [hPref]
    constructor
    · intro hOk
      have hRes := ok_bool_inj hOk
      have ⟨_, hAll⟩ := hIff.mp hRes
      exact List.ext_getElem hLenEq (fun i h1 h2 => hAll i h1 h2)
    · intro hEq
      have hSpec : BytesPrefixSpec pat.val pkg.val :=
        ⟨by rw [hEq], fun i h1 h2 => by simp [hEq]⟩
      rw [hIff.mpr hSpec]

/-- **Slash-Boundary Prefix Soundness**: `package_prefix_matches pre path = ok true`
    iff `path = pre` or `path` begins with `pre` immediately followed by `'/'` (`47#u8`). -/
theorem package_prefix_matches_sound (pre path : Slice Std.U8) :
    package_prefix_matches pre path = ok true ↔ PackagePrefixSpec pre.val path.val := by
  unfold package_prefix_matches
  obtain ⟨b, hPref, hPrefIff⟩ := bytes_prefix_eq_spec pre path
  rw [hPref, bind_ok]
  cases b with
  | false =>
    simp only [Bool.false_eq_true, ↓reduceIte]
    constructor
    · intro h
      have hF := ok_bool_inj h
      cases hF
    · intro hSpec
      have hPrefSpec : BytesPrefixSpec pre.val path.val := by
        rcases hSpec with hEq | ⟨_, hBp, _⟩
        · exact ⟨by rw [hEq], fun i h1 h2 => by simp [hEq]⟩
        · exact hBp
      have hTrue := hPrefIff.mpr hPrefSpec
      cases hTrue
  | true =>
    have hBp : BytesPrefixSpec pre.val path.val := hPrefIff.mp rfl
    simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
    by_cases hLenEq : path.val.length = pre.val.length
    · have hSliceEq : path.len = pre.len := by
        apply UScalar.eq_of_val_eq
        simp [Slice.len, hLenEq]
      simp only [hSliceEq, ↓reduceIte]
      constructor
      · intro _
        left
        exact List.ext_getElem hLenEq (fun i h1 h2 => (hBp.2 i h2 h1).symm)
      · intro _
        trivial
    · have hSliceNe : path.len ≠ pre.len := by
        intro hEq
        have hV := congrArg UScalar.val hEq
        simp [Slice.len] at hV
        exact hLenEq hV
      have hLt : pre.val.length < path.val.length := by have := hBp.1; omega
      simp only [hSliceNe, ↓reduceIte]
      have hPreLenVal : pre.len.val = pre.val.length := by simp [Slice.len]
      have hIn : pre.len.val < path.val.length := by omega
      rw [byte_at_eq_in_bounds path pre.len 47#u8 hIn]
      constructor
      · intro hOk
        have hDec := ok_bool_inj hOk
        have hSlash : (47#u8 : Std.U8) = path.val[pre.len.val]'hIn := of_decide_eq_true hDec
        right
        refine ⟨hLt, hBp, ?_⟩
        simpa [hPreLenVal] using hSlash.symm
      · intro hSpec
        rcases hSpec with hEq | ⟨hLt', _, hSlash⟩
        · exact absurd (congrArg List.length hEq) hLenEq
        · have hEqSlash : (47#u8 : Std.U8) = path.val[pre.len.val]'hIn := by
            simpa [hPreLenVal] using hSlash.symm
          rw [decide_eq_true hEqSlash]

/-- **Headline Recursive-Pattern & Visibility Coherence Theorem (P0-26)**:
    Hax-extracted `policy.pattern_matches_recursive` (called by both
    `Pattern::matches` and `Visibility::allows`) satisfies:
    1. Empty prefix (`[]`) matches every package (including `[]`).
    2. Non-empty prefix matches iff equal or followed by `'/'` (`47#u8`).
    3. In particular, `"app"` never matches `"app2"`. -/
theorem pattern_matches_recursive_coherent (pre pkg : Slice Std.U8) :
    (pattern_matches_recursive pre pkg = ok true ↔ RecursivePatternSpec pre.val pkg.val) ∧
    (let appSlice := Slice.from [97#u8, 112#u8, 112#u8]
       (by rcases System.Platform.numBits_eq with hBits | hBits <;> simp [Usize.max, Usize.numBits, hBits])
     let app2Slice := Slice.from [97#u8, 112#u8, 112#u8, 50#u8]
       (by rcases System.Platform.numBits_eq with hBits | hBits <;> simp [Usize.max, Usize.numBits, hBits])
     pattern_matches_recursive appSlice app2Slice = ok false) := by
  constructor
  · unfold pattern_matches_recursive core.slice.Slice.is_empty
      core.slice.Slice.len rust_primitives.slice.slice_length
    simp only [bind_ok]
    by_cases hEmpty : pre.val = []
    · have hZero : pre.len = 0#usize := by
        apply UScalar.eq_of_val_eq
        simp [Slice.len, hEmpty]
      simp only [hZero, decide_true, ↓reduceIte]
      constructor
      · intro _
        exact Or.inl hEmpty
      · intro _
        trivial
    · have hNonZero : pre.len ≠ 0#usize := by
        intro hZ
        have hV := congrArg UScalar.val hZ
        simp [Slice.len] at hV
        exact hEmpty hV
      simp only [hNonZero, decide_false, Bool.false_eq_true, ↓reduceIte]
      rw [package_prefix_matches_sound pre pkg]
      unfold RecursivePatternSpec
      constructor
      · exact Or.inr
      · intro h
        rcases h with hNil | hPref
        · exact absurd hNil hEmpty
        · exact hPref
  · intro appSlice app2Slice
    have hAppLen : appSlice.len ≠ 0#usize := by
      intro hZ
      have hV := congrArg UScalar.val hZ
      simp [Slice.len, appSlice] at hV
    unfold pattern_matches_recursive core.slice.Slice.is_empty
      core.slice.Slice.len rust_primitives.slice.slice_length
    simp only [bind_ok, hAppLen, decide_false, Bool.false_eq_true, ↓reduceIte]
    unfold package_prefix_matches
    obtain ⟨b, hPref, hIff⟩ := bytes_prefix_eq_spec appSlice app2Slice
    rw [hPref, bind_ok]
    have hBp : BytesPrefixSpec appSlice.val app2Slice.val := by
      refine ⟨by simp [appSlice, app2Slice], fun i h1 h2 => ?_⟩
      match i with
      | 0 => rfl
      | 1 => rfl
      | 2 => rfl
      | n + 3 =>
        have hLt3 : n + 3 < 3 := by simpa [appSlice] using h1
        omega
    have hBTrue : b = true := hIff.mpr hBp
    subst hBTrue
    simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
    have hLenNe : app2Slice.len ≠ appSlice.len := by
      intro hEq
      have hV := congrArg UScalar.val hEq
      simp [Slice.len, appSlice, app2Slice] at hV
    simp only [hLenNe, ↓reduceIte]
    have hIn : appSlice.len.val < app2Slice.val.length := by
      simp [Slice.len, appSlice, app2Slice]
    rw [byte_at_eq_in_bounds app2Slice appSlice.len 47#u8 hIn]
    have hAt3 : app2Slice.val[appSlice.len.val]'hIn = 50#u8 := by
      simp [Slice.len, appSlice, app2Slice]
    rw [hAt3]
    have hNe47 : (47#u8 : Std.U8) ≠ 50#u8 := by decide
    simp [hNe47]

/-- **Headline Workspace App-Isolation Theorem (P0-27)**:
    Hax-extracted `policy.check_pkg_reach` enforces:
    1. `Shared` never reaches any `App(a)` (`Err SharedDependsOnApp`).
    2. `Test` never reaches any `App(a)` (`Err SharedDependsOnApp`).
    3. Distinct apps `App(a)` and `App(b)` with `a ≠ b` never reach each other
       (`Err CrossAppDependency`).
    4. Same app `App(a)` reaches `App(a)` (`Ok ()`), and any domain reaches `Shared`. -/
theorem check_pkg_reach_app_isolation :
    (∀ a : Std.U32,
      check_pkg_reach PkgKind.Shared (PkgKind.App a) =
        ok (core.result.Result.Err ReachRefusal.SharedDependsOnApp)) ∧
    (∀ a : Std.U32,
      check_pkg_reach PkgKind.Test (PkgKind.App a) =
        ok (core.result.Result.Err ReachRefusal.SharedDependsOnApp)) ∧
    (∀ a b : Std.U32, a ≠ b →
      check_pkg_reach (PkgKind.App a) (PkgKind.App b) =
        ok (core.result.Result.Err ReachRefusal.CrossAppDependency)) ∧
    (∀ a : Std.U32,
      check_pkg_reach (PkgKind.App a) (PkgKind.App a) =
        ok (core.result.Result.Ok ())) ∧
    (∀ k : PkgKind,
      check_pkg_reach k PkgKind.Shared =
        ok (core.result.Result.Ok ())) := by
  refine ⟨fun a => rfl, fun a => rfl, ?_, ?_, ?_⟩
  · intro a b hNe
    unfold check_pkg_reach
    simp [hNe]
  · intro a
    unfold check_pkg_reach
    simp
  · intro k
    cases k <;> rfl

end BuriKernel.Verification.Policy
