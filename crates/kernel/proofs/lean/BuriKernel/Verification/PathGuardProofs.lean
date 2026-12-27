import BuriKernel.Verification.PathGuardSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Path Guard Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.path_guard.*`), called directly by `cli/` and
`crates/project`:

1. `is_forbidden_path_byte_sound`: Hax-extracted `is_forbidden_path_byte`
   agrees exactly with `IsForbiddenPathByte` (`\`, `\0`, `:`).
2. `has_forbidden_path_bytes_sound`: Hax-extracted `has_forbidden_path_bytes`
   agrees exactly with `HasForbiddenPathByte` on every byte slice.
3. `is_safe_relative_path_sound`: Hax-extracted `is_safe_relative_path`
   agrees exactly with `SafeRelativePathSpec` on every byte slice.
4. `is_safe_relative_path_never_escapes_root`: when `is_safe_relative_path`
   returns `ok true`, the path is non-empty, has no leading `/`, contains no
   `\`, `\0`, or `:`, has no empty / `.` / `..` segments, and every non-empty
   prefix of its `/`-split segments has strictly positive directory depth
   (`1 ≤ prefixDepth pre`), so it can never escape its root directory.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.path_guard
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.PathGuard

private theorem u8_const_vals :
    (0#u8 : Std.U8).val = 0 ∧
    (46#u8 : Std.U8).val = 46 ∧
    (47#u8 : Std.U8).val = 47 ∧
    (58#u8 : Std.U8).val = 58 ∧
    (92#u8 : Std.U8).val = 92 := by
  decide

private theorem usize_const_vals :
    (0#usize : Std.Usize).val = 0 ∧
    (1#usize : Std.Usize).val = 1 ∧
    (2#usize : Std.Usize).val = 2 := by
  decide

private theorem ok_bool_inj {a b : Bool} (h : (ok a : RustM Bool) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM h
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem slice_get_some (bytes : Slice Std.U8) (idx : Std.Usize)
    (hIn : idx.val < bytes.val.length) :
    core.slice.Slice.get
      (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) bytes idx =
      ok (some (bytes.val[idx.val]'hIn)) := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hLt : idx < Slice.len bytes := by simpa [Slice.len] using hIn
  have hG : bytes[idx]? = some (bytes.val[idx.val]'hIn) := by
    change bytes.val[idx.val]? = some (bytes.val[idx.val]'hIn)
    exact List.getElem?_eq_getElem hIn
  simp only [hLt, ↓reduceIte, rust_primitives.slice.slice_index, Slice.index_usize, hG, bind_ok]

private theorem slice_get_none (bytes : Slice Std.U8) (idx : Std.Usize)
    (hOut : bytes.val.length ≤ idx.val) :
    core.slice.Slice.get
      (core.Usize.Insts.CoreSliceIndexSliceIndexSliceT Std.U8) bytes idx = ok none := by
  simp only [core.slice.Slice.get,
    core.Usize.Insts.CoreSliceIndexSliceIndexSliceT.get,
    rust_primitives.slice.slice_length, bind_ok]
  have hNotLt : ¬ (idx < Slice.len bytes) := by simpa [Slice.len] using hOut
  simp only [hNotLt, ↓reduceIte]

/-- Exact specification of Hax-extracted `path_guard.is_forbidden_path_byte`. -/
theorem is_forbidden_path_byte_sound (byte : Std.U8) :
    ∃ res : Bool,
      is_forbidden_path_byte byte = ok res ∧
      (res = true ↔ IsForbiddenPathByte byte.val) := by
  have ⟨h0, _, _, h58, h92⟩ := u8_const_vals
  refine ⟨((decide (byte = 92#u8)) || (decide (byte = 0#u8))) || (decide (byte = 58#u8)), ?_, ?_⟩
  · rfl
  · unfold IsForbiddenPathByte
    have hEqVal : ∀ (a b : Std.U8), (a = b) ↔ a.val = b.val :=
      fun a b => ⟨congrArg UScalar.val, UScalar.eq_of_val_eq⟩
    simp only [Bool.or_eq_true, decide_eq_true_eq, hEqVal, h0, h58, h92]
    tauto

private theorem has_forbidden_loop_sound (bytes : Slice Std.U8) :
    ∀ (rem : Nat) (idx : Std.Usize) (found : Bool),
      bytes.val.length - idx.val = rem →
      ∃ res : Bool,
        has_forbidden_path_bytes_loop idx bytes found = ok res ∧
        (res = true ↔ found = true ∨ HasForbiddenPathByte (bytes.val.drop idx.val)) := by
  intro rem
  induction rem with
  | zero =>
    intro idx found hRem
    have hOut : bytes.val.length ≤ idx.val := by omega
    refine ⟨found, ?_, ?_⟩
    · unfold has_forbidden_path_bytes_loop
      rw [loop]
      unfold has_forbidden_path_bytes_loop.body
      dsimp only
      rw [slice_get_none bytes idx hOut, bind_ok]
      dsimp only
      rw [bind_ok]
    · have hDrop : bytes.val.drop idx.val = [] := List.drop_eq_nil_iff.mpr hOut
      simp [HasForbiddenPathByte, hDrop]
  | succ prevRem ih =>
    intro idx found hRem
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := bytes.property; omega
    have hNextVal := saturating_add_one_val idx hIdxLtMax
    set byte := bytes.val[idx.val]'hIn
    obtain ⟨bRes, hByteEq, hByteSpec⟩ := is_forbidden_path_byte_sound byte
    obtain ⟨finalRes, hNextLoop, hNextSpec⟩ :=
      ih (UScalar.saturating_add idx 1#usize) (found || bRes) (by omega)
    refine ⟨finalRes, ?_, ?_⟩
    · unfold has_forbidden_path_bytes_loop
      rw [loop]
      unfold has_forbidden_path_bytes_loop.body
      dsimp only
      rw [slice_get_some bytes idx hIn, bind_ok]
      dsimp only
      rw [hByteEq, bind_ok, saturating_add_usize_eq, bind_ok, bind_ok]
      exact hNextLoop
    · have hDropCons : bytes.val.drop idx.val = byte :: bytes.val.drop (idx.val + 1) := by
        exact List.drop_eq_getElem_cons hIn
      rw [hNextSpec, hNextVal, hDropCons]
      unfold HasForbiddenPathByte
      simp only [Bool.or_eq_true, List.mem_cons, hByteSpec]
      constructor
      · rintro ((hF | hB) | ⟨x, hx, hForb⟩)
        · exact Or.inl hF
        · exact Or.inr ⟨byte, Or.inl rfl, hB⟩
        · exact Or.inr ⟨x, Or.inr hx, hForb⟩
      · rintro (hF | ⟨x, rfl | hx, hForb⟩)
        · exact Or.inl (Or.inl hF)
        · exact Or.inl (Or.inr hForb)
        · exact Or.inr ⟨x, hx, hForb⟩

/-- Exact specification of Hax-extracted `path_guard.has_forbidden_path_bytes`. -/
theorem has_forbidden_path_bytes_sound (bytes : Slice Std.U8) :
    ∃ res : Bool,
      has_forbidden_path_bytes bytes = ok res ∧
      (res = true ↔ HasForbiddenPathByte bytes.val) := by
  have h0 : (0#usize : Std.Usize).val = 0 := usize_const_vals.1
  obtain ⟨res, hLoop, hSpec⟩ :=
    has_forbidden_loop_sound bytes bytes.val.length 0#usize false (by simp [h0])
  refine ⟨res, hLoop, ?_⟩
  simpa [h0] using hSpec

private theorem is_invalid_segment_sound (seg : List Std.U8)
    (segLen : Std.Usize) (segAllDots : Bool)
    (hLen : segLen.val = seg.length)
    (hDots : segAllDots = true ↔ ∀ b ∈ seg, b.val = 46) :
    ∃ res : Bool,
      is_invalid_segment segLen segAllDots = ok res ∧
      (res = false ↔ IsValidPathSegment seg) := by
  have ⟨h0, h1, h2⟩ := usize_const_vals
  have hDotVal : (46#u8 : Std.U8).val = 46 := u8_const_vals.2.1
  have hEqVal : ∀ (a b : Std.Usize), (a = b) ↔ a.val = b.val :=
    fun a b => ⟨congrArg UScalar.val, UScalar.eq_of_val_eq⟩
  refine ⟨(decide (segLen = 0#usize)) || (segAllDots && ((decide (segLen = 1#usize)) || (decide (segLen = 2#usize)))),
    rfl, ?_⟩
  · unfold IsValidPathSegment
    simp only [Bool.or_eq_false_iff, Bool.and_eq_false_iff, decide_eq_false_iff_not,
      hEqVal, h0, h1, h2, hLen]
    constructor
    · rintro ⟨hNe0, hNotDot⟩
      refine ⟨?_, ?_, ?_⟩
      · intro hNil; subst hNil; exact hNe0 rfl
      · intro hOne; subst hOne
        rcases hNotDot with hNotAll | ⟨hNe1, _⟩
        · have hAll : segAllDots = true := hDots.mpr (by simp [hDotVal])
          simp [hAll] at hNotAll
        · exact hNe1 rfl
      · intro hTwo; subst hTwo
        rcases hNotDot with hNotAll | ⟨_, hNe2⟩
        · have hAll : segAllDots = true := hDots.mpr (by simp [hDotVal])
          simp [hAll] at hNotAll
        · exact hNe2 rfl
    · rintro ⟨hNeNil, hNe1Dot, hNe2Dot⟩
      refine ⟨?_, ?_⟩
      · intro hLen0
        exact hNeNil (List.eq_nil_of_length_eq_zero hLen0)
      · by_cases hAll : segAllDots = true
        · right
          have hAllDots := hDots.mp hAll
          refine ⟨?_, ?_⟩
          · intro hLen1
            match seg, hLen1 with
            | [a], _ =>
              have ha : a = 46#u8 := UScalar.eq_of_val_eq (by have := hAllDots a (by simp); omega)
              subst ha
              exact hNe1Dot rfl
          · intro hLen2
            match seg, hLen2 with
            | [a, b], _ =>
              have ha : a = 46#u8 := UScalar.eq_of_val_eq (by have := hAllDots a (by simp); omega)
              have hb : b = 46#u8 := UScalar.eq_of_val_eq (by have := hAllDots b (by simp); omega)
              subst ha; subst hb
              exact hNe2Dot rfl
        · left
          cases segAllDots <;> simp_all

private theorem safe_path_loop_sound (bytes : Slice Std.U8) :
    ∀ (rem : Nat) (idx : Std.Usize) (okSoFar : Bool)
      (segLen : Std.Usize) (segAllDots : Bool) (acc : List Std.U8),
      bytes.val.length - idx.val = rem →
      segLen.val = acc.length →
      acc.length ≤ idx.val →
      (segAllDots = true ↔ ∀ b ∈ acc, b.val = 46) →
      ∃ (finalOk : Bool) (finalSegLen : Std.Usize) (finalSegAllDots : Bool)
        (finalAcc : List Std.U8),
        is_safe_relative_path_loop idx bytes okSoFar segLen segAllDots =
          ok (finalOk, finalSegLen, finalSegAllDots) ∧
        finalSegLen.val = finalAcc.length ∧
        (finalSegAllDots = true ↔ ∀ b ∈ finalAcc, b.val = 46) ∧
        (∀ b : Bool,
          is_invalid_segment finalSegLen finalSegAllDots = ok b →
          ((if b then false else finalOk) = true ↔
            okSoFar = true ∧
            (∀ c ∈ bytes.val.drop idx.val, ¬ IsForbiddenPathByte c.val) ∧
            (∀ seg ∈ splitSlashAux acc (bytes.val.drop idx.val), IsValidPathSegment seg))) := by
  intro rem
  induction rem with
  | zero =>
    intro idx okSoFar segLen segAllDots acc hRem hSegLen hAccLe hDots
    have hOut : bytes.val.length ≤ idx.val := by omega
    refine ⟨okSoFar, segLen, segAllDots, acc, ?_, hSegLen, hDots, ?_⟩
    · unfold is_safe_relative_path_loop
      rw [loop]
      unfold is_safe_relative_path_loop.body
      dsimp only
      rw [slice_get_none bytes idx hOut, bind_ok]
      dsimp only
      rw [bind_ok]
    · intro b hInv
      have hDrop : bytes.val.drop idx.val = [] := List.drop_eq_nil_iff.mpr hOut
      have hAccRevLen : segLen.val = acc.reverse.length := by simpa using hSegLen
      have hAccRevDots : segAllDots = true ↔ ∀ c ∈ acc.reverse, c.val = 46 := by
        simpa using hDots
      obtain ⟨bSpec, hInvSpec, hValidIff⟩ :=
        is_invalid_segment_sound acc.reverse segLen segAllDots hAccRevLen hAccRevDots
      have hbEq : b = bSpec := ok_bool_inj (hInv.symm.trans hInvSpec)
      subst hbEq
      rw [hDrop]
      simp only [splitSlashAux, List.mem_singleton, List.not_mem_nil, false_implies,
        forall_const, forall_eq, true_and]
      cases b with
      | true =>
        simp only [↓reduceIte, Bool.false_eq_true, false_iff, not_and]
        intro _ hVal
        have hFalse : true = false := hValidIff.mpr hVal
        exact Bool.noConfusion hFalse
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte]
        have hVal : IsValidPathSegment acc.reverse := hValidIff.mp rfl
        simp [hVal]
  | succ prevRem ih =>
    intro idx okSoFar segLen segAllDots acc hRem hSegLen hAccLe hDots
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := bytes.property; omega
    have hNextIdxVal := saturating_add_one_val idx hIdxLtMax
    have ⟨_, h46, h47, _, _⟩ := u8_const_vals
    have h0 := usize_const_vals.1
    set byte := bytes.val[idx.val]'hIn
    obtain ⟨forbRes, hForbEq, hForbSpec⟩ := is_forbidden_path_byte_sound byte
    set ok2 : Bool := if forbRes then false else okSoFar
    have hOk2Iff : ok2 = true ↔ okSoFar = true ∧ ¬ IsForbiddenPathByte byte.val := by
      dsimp [ok2]
      cases forbRes with
      | true =>
        have hF : IsForbiddenPathByte byte.val := hForbSpec.mp rfl
        simp [hF]
      | false =>
        have hNF : ¬ IsForbiddenPathByte byte.val := fun h => by
          have := hForbSpec.mpr h; exact Bool.noConfusion this
        simp [hNF]
    have hDropCons : bytes.val.drop idx.val = byte :: bytes.val.drop (idx.val + 1) :=
      List.drop_eq_getElem_cons hIn
    by_cases hSlash : byte.val = 47
    · have hByteEq47 : byte = 47#u8 := UScalar.eq_of_val_eq (by omega)
      have hAccRevLen : segLen.val = acc.reverse.length := by simpa using hSegLen
      have hAccRevDots : segAllDots = true ↔ ∀ c ∈ acc.reverse, c.val = 46 := by
        simpa using hDots
      obtain ⟨invRes, hInvEq, hInvSpec⟩ :=
        is_invalid_segment_sound acc.reverse segLen segAllDots hAccRevLen hAccRevDots
      set ok3 : Bool := if invRes then false else ok2
      have hOk3Iff : ok3 = true ↔ ok2 = true ∧ IsValidPathSegment acc.reverse := by
        dsimp [ok3]
        cases invRes with
        | true =>
          have hNV : ¬ IsValidPathSegment acc.reverse := fun h => by
            have := hInvSpec.mpr h; exact Bool.noConfusion this
          simp [hNV]
        | false =>
          have hV : IsValidPathSegment acc.reverse := hInvSpec.mp rfl
          simp [hV]
      obtain ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, hNextLoop, hFLen, hFDots, hFSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) ok3 0#usize true []
          (by omega) (by simp [h0]) (by simp) (by simp)
      refine ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, ?_, hFLen, hFDots, ?_⟩
      · have hBodyEq :
            is_safe_relative_path_loop.body bytes idx okSoFar segLen segAllDots =
              ok (ControlFlow.cont (UScalar.saturating_add idx 1#usize, ok3, 0#usize, true)) := by
          unfold is_safe_relative_path_loop.body
          rw [slice_get_some bytes idx hIn, bind_ok]
          dsimp only
          have hForb' : is_forbidden_path_byte (bytes.val[idx.val]'hIn) = ok forbRes := hForbEq
          have hEq47' : (bytes.val[idx.val]'hIn) = 47#u8 := hByteEq47
          rw [hForb', bind_ok]
          have hOk2M : (if forbRes = true then ok false else ok okSoFar) = ok ok2 := by
            cases forbRes <;> rfl
          rw [hOk2M, bind_ok]
          simp only [hEq47', ↓reduceIte, hInvEq, bind_ok]
          have hOk3M : (if invRes = true then ok false else ok ok2) = ok ok3 := by
            cases invRes <;> rfl
          rw [hOk3M, bind_ok, bind_ok]
          simp only [saturating_add_usize_eq, bind_ok]
          rfl
        rw [is_safe_relative_path_loop, loop]
        dsimp only
        rw [hBodyEq, bind_ok]
        unfold is_safe_relative_path_loop at hNextLoop
        exact hNextLoop
      · intro b hInv
        rw [hFSpec b hInv, hNextIdxVal, hDropCons, hOk3Iff, hOk2Iff]
        simp only [splitSlashAux, hSlash, ↓reduceIte, List.mem_cons, forall_eq_or_imp]
        tauto
    · have hByteNe47 : byte ≠ 47#u8 := fun h => hSlash (by have := congrArg UScalar.val h; omega)
      have hSegLtMax : segLen.val < Usize.max := by omega
      have hNextSegLenVal := saturating_add_one_val segLen hSegLtMax
      set segLen2 := UScalar.saturating_add segLen 1#usize
      set nextAllDots : Bool := if (byte != 46#u8) then false else segAllDots
      have hNextDots : nextAllDots = true ↔ ∀ c ∈ (byte :: acc), c.val = 46 := by
        dsimp [nextAllDots]
        by_cases hDot : byte.val = 46
        · have hByteEq46 : byte = 46#u8 := UScalar.eq_of_val_eq (by omega)
          simp only [hByteEq46, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte,
            List.mem_cons, forall_eq_or_imp, h46, true_and, hDots]
        · have hByteNe46 : (byte != 46#u8) = true := bne_iff_ne.mpr
            (fun h => hDot (by have := congrArg UScalar.val h; omega))
          simp only [hByteNe46, ↓reduceIte, Bool.false_eq_true, false_iff,
            List.mem_cons, forall_eq_or_imp, not_and]
          intro hEq; exact absurd hEq hDot
      obtain ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, hNextLoop, hFLen, hFDots, hFSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) ok2 segLen2 nextAllDots (byte :: acc)
          (by omega) (by simp [segLen2, hNextSegLenVal, hSegLen]) (by simp; omega) hNextDots
      refine ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, ?_, hFLen, hFDots, ?_⟩
      · have hBodyEq :
            is_safe_relative_path_loop.body bytes idx okSoFar segLen segAllDots =
              ok (ControlFlow.cont (UScalar.saturating_add idx 1#usize, ok2, segLen2, nextAllDots)) := by
          unfold is_safe_relative_path_loop.body
          rw [slice_get_some bytes idx hIn, bind_ok]
          dsimp only
          have hForb' : is_forbidden_path_byte (bytes.val[idx.val]'hIn) = ok forbRes := hForbEq
          have hNe47' : (bytes.val[idx.val]'hIn) ≠ 47#u8 := hByteNe47
          rw [hForb', bind_ok]
          have hOk2M : (if forbRes = true then ok false else ok okSoFar) = ok ok2 := by
            cases forbRes <;> rfl
          rw [hOk2M, bind_ok]
          simp only [hNe47', ↓reduceIte, saturating_add_usize_eq, bind_ok]
          have hDotsM : (if ((bytes.val[idx.val]'hIn) != 46#u8) = true then ok false else ok segAllDots) =
              ok nextAllDots := by
            change (if (byte != 46#u8) = true then ok false else ok segAllDots) = ok nextAllDots
            dsimp [nextAllDots]
            cases (byte != 46#u8) <;> rfl
          rw [hDotsM, bind_ok, bind_ok]
          rfl
        rw [is_safe_relative_path_loop, loop]
        dsimp only
        rw [hBodyEq, bind_ok]
        unfold is_safe_relative_path_loop at hNextLoop
        exact hNextLoop
      · intro b hInv
        rw [hFSpec b hInv, hNextIdxVal, hDropCons, hOk2Iff]
        simp only [splitSlashAux, hSlash, ↓reduceIte, List.mem_cons, forall_eq_or_imp]
        exact ⟨fun ⟨⟨h1, h2⟩, h3, h4⟩ => ⟨h1, ⟨h2, h3⟩, h4⟩,
               fun ⟨h1, ⟨h2, h3⟩, h4⟩ => ⟨⟨h1, h2⟩, h3, h4⟩⟩

/-- **Exact Specification of Hax-Extracted `path_guard.is_safe_relative_path`**:
    `is_safe_relative_path bytes` always terminates cleanly and returns `ok true`
    if and only if `SafeRelativePathSpec bytes.val` holds. -/
theorem is_safe_relative_path_sound (bytes : Slice Std.U8) :
    ∃ res : Bool,
      is_safe_relative_path bytes = ok res ∧
      (res = true ↔ SafeRelativePathSpec bytes.val) := by
  have h0 := usize_const_vals.1
  obtain ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, hLoop, hFLen, hFDots, hFSpec⟩ :=
    safe_path_loop_sound bytes bytes.val.length 0#usize true 0#usize true []
      (by simp [h0]) (by simp [h0]) (by simp [h0]) (by simp)
  have hAccRevLen : finalSegLen.val = finalAcc.reverse.length := by simpa using hFLen
  have hAccRevDots : finalSegAllDots = true ↔ ∀ c ∈ finalAcc.reverse, c.val = 46 := by
    simpa using hFDots
  obtain ⟨invRes, hInvEq, _⟩ :=
    is_invalid_segment_sound finalAcc.reverse finalSegLen finalSegAllDots hAccRevLen hAccRevDots
  refine ⟨if invRes then false else finalOk, ?_, ?_⟩
  · unfold is_safe_relative_path
    rw [hLoop, bind_ok]
    trans (do
      let b ← is_invalid_segment finalSegLen finalSegAllDots
      if b = true then ok false else ok finalOk)
    · rfl
    · rw [hInvEq, bind_ok]
      cases invRes <;> rfl
  · have hCore := hFSpec invRes hInvEq
    simp only [h0, List.drop_zero, true_and] at hCore
    rw [hCore]
    unfold SafeRelativePathSpec splitSlash
    constructor
    · rintro ⟨hNoForb, hValidSegs⟩
      refine ⟨?_, ?_, hNoForb, hValidSegs⟩
      · intro hNil
        have hEmptyIn : [] ∈ splitSlashAux [] bytes.val := by simp [hNil, splitSlashAux]
        exact (hValidSegs [] hEmptyIn).1 rfl
      · intro hNonEmpty hLead47
        match hB : bytes.val with
        | [] => simp [hB] at hNonEmpty
        | b :: rest =>
          have hb47 : b.val = 47 := by simpa [hB] using hLead47
          have hEmptyIn : [] ∈ splitSlashAux [] bytes.val := by
            simp [hB, splitSlashAux, hb47]
          exact (hValidSegs [] hEmptyIn).1 rfl
    · rintro ⟨_, _, hNoForb, hValidSegs⟩
      exact ⟨hNoForb, hValidSegs⟩

private theorem prefixDepth_of_all_valid :
    ∀ segs : List (List Std.U8),
      (∀ seg ∈ segs, IsValidPathSegment seg) →
      prefixDepth segs = (segs.length : Int) := by
  intro segs
  induction segs with
  | nil =>
    intro _
    rfl
  | cons seg rest ih =>
    intro hAll
    have hHead : IsValidPathSegment seg := hAll seg (by simp)
    have hRest : ∀ s ∈ rest, IsValidPathSegment s := fun s hs => hAll s (by simp [hs])
    have hDelta : segmentDepthDelta seg = 1 := by
      unfold segmentDepthDelta
      rcases hHead with ⟨hNeNil, hNe1, hNe2⟩
      simp [hNeNil, hNe1, hNe2]
    unfold prefixDepth
    rw [hDelta, ih hRest]
    simp
    omega

/-- **Headline Path-Traversal Escape-Freedom Theorem**:
    Whenever Hax-extracted `path_guard.is_safe_relative_path` returns `ok true`,
    the path is non-empty, has no leading `/`, contains no `\`, `\0`, or `:`,
    has no empty / `.` / `..` segments, and every non-empty prefix of its
    `/`-split segments has strictly positive directory depth (`1 ≤ prefixDepth pre`),
    guaranteeing it can never escape its root directory. -/
theorem is_safe_relative_path_never_escapes_root (bytes : Slice Std.U8)
    (hSafe : is_safe_relative_path bytes = ok true) :
    bytes.val ≠ [] ∧
    (∀ (hNonEmpty : 0 < bytes.val.length), (bytes.val[0]'hNonEmpty).val ≠ 47) ∧
    (∀ b ∈ bytes.val, b.val ≠ 92 ∧ b.val ≠ 0 ∧ b.val ≠ 58) ∧
    (∀ seg ∈ splitSlash bytes.val, seg ≠ [] ∧ seg ≠ [46#u8] ∧ seg ≠ [46#u8, 46#u8]) ∧
    (∀ pre suf, splitSlash bytes.val = pre ++ suf → pre ≠ [] → 1 ≤ prefixDepth pre) := by
  obtain ⟨res, hResEq, hResIff⟩ := is_safe_relative_path_sound bytes
  have hResTrue : res = true := ok_bool_inj (hResEq.symm.trans hSafe)
  have ⟨hNonEmpty, hNoLead, hNoForb, hValidSegs⟩ := hResIff.mp hResTrue
  refine ⟨hNonEmpty, hNoLead, ?_, hValidSegs, ?_⟩
  · intro b hb
    have hNF := hNoForb b hb
    unfold IsForbiddenPathByte at hNF
    tauto
  · intro pre suf hSplit hPreNonEmpty
    have hPreValid : ∀ seg ∈ pre, IsValidPathSegment seg := by
      intro seg hInPre
      apply hValidSegs seg
      rw [hSplit]
      exact List.mem_append_left suf hInPre
    rw [prefixDepth_of_all_valid pre hPreValid]
    cases pre with
    | nil => exact absurd rfl hPreNonEmpty
    | cons _ _ => simp

/-- Exact specification of Hax-extracted `path_guard.is_backslash_or_nul`. -/
theorem is_backslash_or_nul_sound (byte : Std.U8) :
    ∃ res : Bool,
      is_backslash_or_nul byte = ok res ∧
      (res = true ↔ IsBackslashOrNul byte.val) := by
  have ⟨h0, _, _, _, h92⟩ := u8_const_vals
  refine ⟨(decide (byte = 92#u8)) || (decide (byte = 0#u8)), ?_, ?_⟩
  · rfl
  · unfold IsBackslashOrNul
    have hEqVal : ∀ (a b : Std.U8), (a = b) ↔ a.val = b.val :=
      fun a b => ⟨congrArg UScalar.val, UScalar.eq_of_val_eq⟩
    simp only [Bool.or_eq_true, decide_eq_true_eq, hEqVal, h0, h92]

private theorem has_backslash_or_nul_loop_sound (bytes : Slice Std.U8) :
    ∀ (rem : Nat) (idx : Std.Usize) (found : Bool),
      bytes.val.length - idx.val = rem →
      ∃ res : Bool,
        has_backslash_or_nul_loop idx bytes found = ok res ∧
        (res = true ↔ found = true ∨ HasBackslashOrNul (bytes.val.drop idx.val)) := by
  intro rem
  induction rem with
  | zero =>
    intro idx found hRem
    have hOut : bytes.val.length ≤ idx.val := by omega
    refine ⟨found, ?_, ?_⟩
    · unfold has_backslash_or_nul_loop
      rw [loop]
      unfold has_backslash_or_nul_loop.body
      dsimp only
      rw [slice_get_none bytes idx hOut, bind_ok]
      dsimp only
      rw [bind_ok]
    · have hDrop : bytes.val.drop idx.val = [] := List.drop_eq_nil_iff.mpr hOut
      simp [HasBackslashOrNul, hDrop]
  | succ prevRem ih =>
    intro idx found hRem
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := bytes.property; omega
    have hNextVal := saturating_add_one_val idx hIdxLtMax
    set byte := bytes.val[idx.val]'hIn
    obtain ⟨bRes, hByteEq, hByteSpec⟩ := is_backslash_or_nul_sound byte
    obtain ⟨finalRes, hNextLoop, hNextSpec⟩ :=
      ih (UScalar.saturating_add idx 1#usize) (found || bRes) (by omega)
    refine ⟨finalRes, ?_, ?_⟩
    · unfold has_backslash_or_nul_loop
      rw [loop]
      unfold has_backslash_or_nul_loop.body
      dsimp only
      rw [slice_get_some bytes idx hIn, bind_ok]
      dsimp only
      rw [hByteEq, bind_ok, saturating_add_usize_eq, bind_ok, bind_ok]
      exact hNextLoop
    · have hDropCons : bytes.val.drop idx.val = byte :: bytes.val.drop (idx.val + 1) := by
        exact List.drop_eq_getElem_cons hIn
      rw [hNextSpec, hNextVal, hDropCons]
      unfold HasBackslashOrNul
      simp only [Bool.or_eq_true, List.mem_cons, hByteSpec]
      constructor
      · rintro ((hF | hB) | ⟨x, hx, hForb⟩)
        · exact Or.inl hF
        · exact Or.inr ⟨byte, Or.inl rfl, hB⟩
        · exact Or.inr ⟨x, Or.inr hx, hForb⟩
      · rintro (hF | ⟨x, rfl | hx, hForb⟩)
        · exact Or.inl (Or.inl hF)
        · exact Or.inl (Or.inr hForb)
        · exact Or.inr ⟨x, hx, hForb⟩

/-- Exact specification of Hax-extracted `path_guard.has_backslash_or_nul`. -/
theorem has_backslash_or_nul_sound (bytes : Slice Std.U8) :
    ∃ res : Bool,
      has_backslash_or_nul bytes = ok res ∧
      (res = true ↔ HasBackslashOrNul bytes.val) := by
  have h0 : (0#usize : Std.Usize).val = 0 := usize_const_vals.1
  obtain ⟨res, hLoop, hSpec⟩ :=
    has_backslash_or_nul_loop_sound bytes bytes.val.length 0#usize false (by simp [h0])
  refine ⟨res, hLoop, ?_⟩
  simpa [h0] using hSpec

private theorem safe_posix_path_loop_sound (bytes : Slice Std.U8) :
    ∀ (rem : Nat) (idx : Std.Usize) (okSoFar : Bool)
      (segLen : Std.Usize) (segAllDots : Bool) (acc : List Std.U8),
      bytes.val.length - idx.val = rem →
      segLen.val = acc.length →
      acc.length ≤ idx.val →
      (segAllDots = true ↔ ∀ b ∈ acc, b.val = 46) →
      ∃ (finalOk : Bool) (finalSegLen : Std.Usize) (finalSegAllDots : Bool)
        (finalAcc : List Std.U8),
        is_safe_posix_relative_path_loop idx bytes okSoFar segLen segAllDots =
          ok (finalOk, finalSegLen, finalSegAllDots) ∧
        finalSegLen.val = finalAcc.length ∧
        (finalSegAllDots = true ↔ ∀ b ∈ finalAcc, b.val = 46) ∧
        (∀ b : Bool,
          is_invalid_segment finalSegLen finalSegAllDots = ok b →
          ((if b then false else finalOk) = true ↔
            okSoFar = true ∧
            (∀ c ∈ bytes.val.drop idx.val, ¬ IsBackslashOrNul c.val) ∧
            (∀ seg ∈ splitSlashAux acc (bytes.val.drop idx.val), IsValidPathSegment seg))) := by
  intro rem
  induction rem with
  | zero =>
    intro idx okSoFar segLen segAllDots acc hRem hSegLen hAccLe hDots
    have hOut : bytes.val.length ≤ idx.val := by omega
    refine ⟨okSoFar, segLen, segAllDots, acc, ?_, hSegLen, hDots, ?_⟩
    · unfold is_safe_posix_relative_path_loop
      rw [loop]
      unfold is_safe_posix_relative_path_loop.body
      dsimp only
      rw [slice_get_none bytes idx hOut, bind_ok]
      dsimp only
      rw [bind_ok]
    · intro b hInv
      have hDrop : bytes.val.drop idx.val = [] := List.drop_eq_nil_iff.mpr hOut
      have hAccRevLen : segLen.val = acc.reverse.length := by simpa using hSegLen
      have hAccRevDots : segAllDots = true ↔ ∀ c ∈ acc.reverse, c.val = 46 := by
        simpa using hDots
      obtain ⟨bSpec, hInvSpec, hValidIff⟩ :=
        is_invalid_segment_sound acc.reverse segLen segAllDots hAccRevLen hAccRevDots
      have hbEq : b = bSpec := ok_bool_inj (hInv.symm.trans hInvSpec)
      subst hbEq
      rw [hDrop]
      simp only [splitSlashAux, List.mem_singleton, List.not_mem_nil, false_implies,
        forall_const, forall_eq, true_and]
      cases b with
      | true =>
        simp only [↓reduceIte, Bool.false_eq_true, false_iff, not_and]
        intro _ hVal
        have hFalse : true = false := hValidIff.mpr hVal
        exact Bool.noConfusion hFalse
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte]
        have hVal : IsValidPathSegment acc.reverse := hValidIff.mp rfl
        simp [hVal]
  | succ prevRem ih =>
    intro idx okSoFar segLen segAllDots acc hRem hSegLen hAccLe hDots
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by have := bytes.property; omega
    have hNextIdxVal := saturating_add_one_val idx hIdxLtMax
    have ⟨_, h46, h47, _, _⟩ := u8_const_vals
    have h0 := usize_const_vals.1
    set byte := bytes.val[idx.val]'hIn
    obtain ⟨forbRes, hForbEq, hForbSpec⟩ := is_backslash_or_nul_sound byte
    set ok2 : Bool := if forbRes then false else okSoFar
    have hOk2Iff : ok2 = true ↔ okSoFar = true ∧ ¬ IsBackslashOrNul byte.val := by
      dsimp [ok2]
      cases forbRes with
      | true =>
        have hF : IsBackslashOrNul byte.val := hForbSpec.mp rfl
        simp [hF]
      | false =>
        have hNF : ¬ IsBackslashOrNul byte.val := fun h => by
          have := hForbSpec.mpr h; exact Bool.noConfusion this
        simp [hNF]
    have hDropCons : bytes.val.drop idx.val = byte :: bytes.val.drop (idx.val + 1) :=
      List.drop_eq_getElem_cons hIn
    by_cases hSlash : byte.val = 47
    · have hByteEq47 : byte = 47#u8 := UScalar.eq_of_val_eq (by omega)
      have hAccRevLen : segLen.val = acc.reverse.length := by simpa using hSegLen
      have hAccRevDots : segAllDots = true ↔ ∀ c ∈ acc.reverse, c.val = 46 := by
        simpa using hDots
      obtain ⟨invRes, hInvEq, hInvSpec⟩ :=
        is_invalid_segment_sound acc.reverse segLen segAllDots hAccRevLen hAccRevDots
      set ok3 : Bool := if invRes then false else ok2
      have hOk3Iff : ok3 = true ↔ ok2 = true ∧ IsValidPathSegment acc.reverse := by
        dsimp [ok3]
        cases invRes with
        | true =>
          have hNV : ¬ IsValidPathSegment acc.reverse := fun h => by
            have := hInvSpec.mpr h; exact Bool.noConfusion this
          simp [hNV]
        | false =>
          have hV : IsValidPathSegment acc.reverse := hInvSpec.mp rfl
          simp [hV]
      obtain ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, hNextLoop, hFLen, hFDots, hFSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) ok3 0#usize true []
          (by omega) (by simp [h0]) (by simp) (by simp)
      refine ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, ?_, hFLen, hFDots, ?_⟩
      · have hBodyEq :
            is_safe_posix_relative_path_loop.body bytes idx okSoFar segLen segAllDots =
              ok (ControlFlow.cont (UScalar.saturating_add idx 1#usize, ok3, 0#usize, true)) := by
          unfold is_safe_posix_relative_path_loop.body
          rw [slice_get_some bytes idx hIn, bind_ok]
          dsimp only
          have hForb' : is_backslash_or_nul (bytes.val[idx.val]'hIn) = ok forbRes := hForbEq
          have hEq47' : (bytes.val[idx.val]'hIn) = 47#u8 := hByteEq47
          rw [hForb', bind_ok]
          have hOk2M : (if forbRes = true then ok false else ok okSoFar) = ok ok2 := by
            cases forbRes <;> rfl
          rw [hOk2M, bind_ok]
          simp only [hEq47', ↓reduceIte, hInvEq, bind_ok]
          have hOk3M : (if invRes = true then ok false else ok ok2) = ok ok3 := by
            cases invRes <;> rfl
          rw [hOk3M, bind_ok, bind_ok]
          simp only [saturating_add_usize_eq, bind_ok]
          rfl
        rw [is_safe_posix_relative_path_loop, loop]
        dsimp only
        rw [hBodyEq, bind_ok]
        unfold is_safe_posix_relative_path_loop at hNextLoop
        exact hNextLoop
      · intro b hInv
        rw [hFSpec b hInv, hNextIdxVal, hDropCons, hOk3Iff, hOk2Iff]
        simp only [splitSlashAux, hSlash, ↓reduceIte, List.mem_cons, forall_eq_or_imp]
        tauto
    · have hByteNe47 : byte ≠ 47#u8 := fun h => hSlash (by have := congrArg UScalar.val h; omega)
      have hSegLtMax : segLen.val < Usize.max := by omega
      have hNextSegLenVal := saturating_add_one_val segLen hSegLtMax
      set segLen2 := UScalar.saturating_add segLen 1#usize
      set nextAllDots : Bool := if (byte != 46#u8) then false else segAllDots
      have hNextDots : nextAllDots = true ↔ ∀ c ∈ (byte :: acc), c.val = 46 := by
        dsimp [nextAllDots]
        by_cases hDot : byte.val = 46
        · have hByteEq46 : byte = 46#u8 := UScalar.eq_of_val_eq (by omega)
          simp only [hByteEq46, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte,
            List.mem_cons, forall_eq_or_imp, h46, true_and, hDots]
        · have hByteNe46 : (byte != 46#u8) = true := bne_iff_ne.mpr
            (fun h => hDot (by have := congrArg UScalar.val h; omega))
          simp only [hByteNe46, ↓reduceIte, Bool.false_eq_true, false_iff,
            List.mem_cons, forall_eq_or_imp, not_and]
          intro hEq; exact absurd hEq hDot
      obtain ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, hNextLoop, hFLen, hFDots, hFSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) ok2 segLen2 nextAllDots (byte :: acc)
          (by omega) (by simp [segLen2, hNextSegLenVal, hSegLen]) (by simp; omega) hNextDots
      refine ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, ?_, hFLen, hFDots, ?_⟩
      · have hBodyEq :
            is_safe_posix_relative_path_loop.body bytes idx okSoFar segLen segAllDots =
              ok (ControlFlow.cont (UScalar.saturating_add idx 1#usize, ok2, segLen2, nextAllDots)) := by
          unfold is_safe_posix_relative_path_loop.body
          rw [slice_get_some bytes idx hIn, bind_ok]
          dsimp only
          have hForb' : is_backslash_or_nul (bytes.val[idx.val]'hIn) = ok forbRes := hForbEq
          have hNe47' : (bytes.val[idx.val]'hIn) ≠ 47#u8 := hByteNe47
          rw [hForb', bind_ok]
          have hOk2M : (if forbRes = true then ok false else ok okSoFar) = ok ok2 := by
            cases forbRes <;> rfl
          rw [hOk2M, bind_ok]
          simp only [hNe47', ↓reduceIte, saturating_add_usize_eq, bind_ok]
          have hDotsM : (if ((bytes.val[idx.val]'hIn) != 46#u8) = true then ok false else ok segAllDots) =
              ok nextAllDots := by
            change (if (byte != 46#u8) = true then ok false else ok segAllDots) = ok nextAllDots
            dsimp [nextAllDots]
            cases (byte != 46#u8) <;> rfl
          rw [hDotsM, bind_ok, bind_ok]
          rfl
        rw [is_safe_posix_relative_path_loop, loop]
        dsimp only
        rw [hBodyEq, bind_ok]
        unfold is_safe_posix_relative_path_loop at hNextLoop
        exact hNextLoop
      · intro b hInv
        rw [hFSpec b hInv, hNextIdxVal, hDropCons, hOk2Iff]
        simp only [splitSlashAux, hSlash, ↓reduceIte, List.mem_cons, forall_eq_or_imp]
        exact ⟨fun ⟨⟨h1, h2⟩, h3, h4⟩ => ⟨h1, ⟨h2, h3⟩, h4⟩,
               fun ⟨h1, ⟨h2, h3⟩, h4⟩ => ⟨⟨h1, h2⟩, h3, h4⟩⟩

/-- **Exact Specification of Hax-Extracted `path_guard.is_safe_posix_relative_path`**:
    `is_safe_posix_relative_path bytes` always terminates cleanly and returns `ok true`
    if and only if `SafePosixRelativePathSpec bytes.val` holds. -/
theorem is_safe_posix_relative_path_sound (bytes : Slice Std.U8) :
    ∃ res : Bool,
      is_safe_posix_relative_path bytes = ok res ∧
      (res = true ↔ SafePosixRelativePathSpec bytes.val) := by
  have h0 := usize_const_vals.1
  obtain ⟨finalOk, finalSegLen, finalSegAllDots, finalAcc, hLoop, hFLen, hFDots, hFSpec⟩ :=
    safe_posix_path_loop_sound bytes bytes.val.length 0#usize true 0#usize true []
      (by simp [h0]) (by simp [h0]) (by simp [h0]) (by simp)
  have hAccRevLen : finalSegLen.val = finalAcc.reverse.length := by simpa using hFLen
  have hAccRevDots : finalSegAllDots = true ↔ ∀ c ∈ finalAcc.reverse, c.val = 46 := by
    simpa using hFDots
  obtain ⟨invRes, hInvEq, _⟩ :=
    is_invalid_segment_sound finalAcc.reverse finalSegLen finalSegAllDots hAccRevLen hAccRevDots
  refine ⟨if invRes then false else finalOk, ?_, ?_⟩
  · unfold is_safe_posix_relative_path
    rw [hLoop, bind_ok]
    trans (do
      let b ← is_invalid_segment finalSegLen finalSegAllDots
      if b = true then ok false else ok finalOk)
    · rfl
    · rw [hInvEq, bind_ok]
      cases invRes <;> rfl
  · have hCore := hFSpec invRes hInvEq
    simp only [h0, List.drop_zero, true_and] at hCore
    rw [hCore]
    unfold SafePosixRelativePathSpec splitSlash
    constructor
    · rintro ⟨hNoForb, hValidSegs⟩
      refine ⟨?_, ?_, hNoForb, hValidSegs⟩
      · intro hNil
        have hEmptyIn : [] ∈ splitSlashAux [] bytes.val := by simp [hNil, splitSlashAux]
        exact (hValidSegs [] hEmptyIn).1 rfl
      · intro hNonEmpty hLead47
        match hB : bytes.val with
        | [] => simp [hB] at hNonEmpty
        | b :: rest =>
          have hb47 : b.val = 47 := by simpa [hB] using hLead47
          have hEmptyIn : [] ∈ splitSlashAux [] bytes.val := by
            simp [hB, splitSlashAux, hb47]
          exact (hValidSegs [] hEmptyIn).1 rfl
    · rintro ⟨_, _, hNoForb, hValidSegs⟩
      exact ⟨hNoForb, hValidSegs⟩

/-- **POSIX Path-Traversal Escape-Freedom Theorem**:
    Whenever Hax-extracted `path_guard.is_safe_posix_relative_path` returns
    `ok true`, the path is non-empty, has no leading `/`, contains no `\` or
    `\0`, has no empty / `.` / `..` segments, and every non-empty prefix of its
    `/`-split segments has strictly positive directory depth (`1 ≤ prefixDepth pre`),
    guaranteeing it can never escape its root directory. -/
theorem is_safe_posix_relative_path_never_escapes_root (bytes : Slice Std.U8)
    (hSafe : is_safe_posix_relative_path bytes = ok true) :
    bytes.val ≠ [] ∧
    (∀ (hNonEmpty : 0 < bytes.val.length), (bytes.val[0]'hNonEmpty).val ≠ 47) ∧
    (∀ b ∈ bytes.val, b.val ≠ 92 ∧ b.val ≠ 0) ∧
    (∀ seg ∈ splitSlash bytes.val, seg ≠ [] ∧ seg ≠ [46#u8] ∧ seg ≠ [46#u8, 46#u8]) ∧
    (∀ pre suf, splitSlash bytes.val = pre ++ suf → pre ≠ [] → 1 ≤ prefixDepth pre) := by
  obtain ⟨res, hResEq, hResIff⟩ := is_safe_posix_relative_path_sound bytes
  have hResTrue : res = true := ok_bool_inj (hResEq.symm.trans hSafe)
  have ⟨hNonEmpty, hNoLead, hNoForb, hValidSegs⟩ := hResIff.mp hResTrue
  refine ⟨hNonEmpty, hNoLead, ?_, hValidSegs, ?_⟩
  · intro b hb
    have hNF := hNoForb b hb
    unfold IsBackslashOrNul at hNF
    tauto
  · intro pre suf hSplit hPreNonEmpty
    have hPreValid : ∀ seg ∈ pre, IsValidPathSegment seg := by
      intro seg hInPre
      apply hValidSegs seg
      rw [hSplit]
      exact List.mem_append_left suf hInPre
    rw [prefixDepth_of_all_valid pre hPreValid]
    cases pre with
    | nil => exact absurd rfl hPreNonEmpty
    | cons _ _ => simp

end BuriKernel.Verification.PathGuard
