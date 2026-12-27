import BuriKernel.Verification.ExeIdentitySpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Executable-Identity Parser Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.exe_identity.*`), which is called directly by
`cli/src/build/exe_identity.rs`:

1. `parse_gnu_build_id_span_with_in_bounds`: whenever
   `parse_gnu_build_id_span_with noteBytes endian align = ok (some (start, len))`,
   `start + len ≤ noteBytes.length` (no out-of-bounds slicing or overflow).
2. `parse_gnu_build_id_span_in_bounds`: whenever
   `parse_gnu_build_id_span noteBytes = ok (some (start, len))`,
   `start + len ≤ noteBytes.length`.
3. `parse_macho_uuid_span_in_bounds`: whenever
   `parse_macho_uuid_span commands endian ncmds = ok (some (start, len))`,
   `len = 16` and `start + len ≤ commands.length`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.exe_identity
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.ExeIdentity

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_option_some_inj {α : Type _} {a b : α}
    (hEq : (ok (some a) : RustM (Option α)) = ok (some b)) : a = b :=
  Option.some.inj (ok_val_inj hEq)

private theorem ok_none_ne_some {α : Type _} {a : α}
    (hEq : (ok none : RustM (Option α)) = ok (some a)) : False := by
  have h := ok_val_inj hEq
  cases h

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
  | true =>
    simp at hAfterOv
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

private theorem option_try_branch_some {α : Type _} (x : α) :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (some x) =
      ok (core.ops.control_flow.ControlFlow.Continue x) := rfl

private theorem option_try_branch_none {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (none : Option α) =
      ok (core.ops.control_flow.ControlFlow.Break (none : Option core.convert.Infallible)) := rfl

private theorem option_from_residual {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual α
      (none : Option core.convert.Infallible) = ok (none : Option α) := rfl

private theorem parse_gnu_build_id_span_with_body_spec
    (noteBytes : Slice Std.U8) (endian : Endian) (align cursor : Std.Usize)
    (cf : ControlFlow Std.Usize (Option (Std.Usize × Std.Usize)))
    (hBody : parse_gnu_build_id_span_with_loop.body noteBytes endian align cursor = ok cf) :
    match cf with
    | ControlFlow.done (some (start, len)) => SpanInBounds noteBytes.val start len
    | ControlFlow.done none => True
    | ControlFlow.cont nextCursor => cursor.val < noteBytes.val.length ∧ cursor.val < nextCursor.val := by
  unfold parse_gnu_build_id_span_with_loop.body at hBody
  unfold core.slice.Slice.len rust_primitives.slice.slice_length at hBody
  simp only [bind_ok] at hBody
  by_cases hLt : cursor < Slice.len noteBytes
  · simp only [hLt, ↓reduceIte] at hBody
    have hCursorLt : cursor.val < noteBytes.val.length := by simpa [Slice.len] using hLt
    obtain ⟨o0, _, hBody⟩ := rustm_bind_eq_ok hBody
    cases o0 with
    | none =>
      simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
      have hCf := ok_val_inj hBody; subst hCf; trivial
    | some val0 =>
      simp only [option_try_branch_some, lift, bind_ok] at hBody
      obtain ⟨o1, _, hBody⟩ := rustm_bind_eq_ok hBody
      cases o1 with
      | none =>
        simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
        have hCf := ok_val_inj hBody; subst hCf; trivial
      | some val1 =>
        simp only [option_try_branch_some, bind_ok] at hBody
        obtain ⟨o2, _, hBody⟩ := rustm_bind_eq_ok hBody
        cases o2 with
        | none =>
          simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
          have hCf := ok_val_inj hBody; subst hCf; trivial
        | some val2 =>
          simp only [option_try_branch_some, bind_ok] at hBody
          obtain ⟨o3, _, hBody⟩ := rustm_bind_eq_ok hBody
          cases o3 with
          | none =>
            simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
            have hCf := ok_val_inj hBody; subst hCf; trivial
          | some val3 =>
            simp only [option_try_branch_some, bind_ok] at hBody
            obtain ⟨o4, _, hBody⟩ := rustm_bind_eq_ok hBody
            cases o4 with
            | none =>
              simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
              have hCf := ok_val_inj hBody; subst hCf; trivial
            | some val4 =>
              simp only [option_try_branch_some, bind_ok] at hBody
              obtain ⟨o5, hAdd5, hBody⟩ := rustm_bind_eq_ok hBody
              cases o5 with
              | none =>
                simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                have hCf := ok_val_inj hBody; subst hCf; trivial
              | some val5 =>
                simp only [option_try_branch_some, bind_ok] at hBody
                have hVal5 := checked_add_usize_some hAdd5
                have h12 : (12#usize : Std.Usize).val = 12 := by
                  rcases System.Platform.numBits_eq with hBits | hBits <;> simp [UScalar.val, hBits]
                obtain ⟨o6, _, hBody⟩ := rustm_bind_eq_ok hBody
                cases o6 with
                | none =>
                  simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                  have hCf := ok_val_inj hBody; subst hCf; trivial
                | some val6 =>
                  simp only [option_try_branch_some, bind_ok] at hBody
                  obtain ⟨o7, _, hBody⟩ := rustm_bind_eq_ok hBody
                  cases o7 with
                  | none =>
                    simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                    have hCf := ok_val_inj hBody; subst hCf; trivial
                  | some val7 =>
                    simp only [option_try_branch_some, bind_ok] at hBody
                    obtain ⟨o8, hAdd8, hBody⟩ := rustm_bind_eq_ok hBody
                    cases o8 with
                    | none =>
                      simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                      have hCf := ok_val_inj hBody; subst hCf; trivial
                    | some val8 =>
                      simp only [option_try_branch_some, bind_ok] at hBody
                      have hVal8 := checked_add_usize_some hAdd8
                      obtain ⟨o9, hAdd9, hBody⟩ := rustm_bind_eq_ok hBody
                      cases o9 with
                      | none =>
                        simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                        have hCf := ok_val_inj hBody; subst hCf; trivial
                      | some val9 =>
                        simp only [option_try_branch_some, bind_ok] at hBody
                        have hVal9 := checked_add_usize_some hAdd9
                        by_cases hOob : (val6 > Slice.len noteBytes) || (val9 > Slice.len noteBytes)
                        · simp only [hOob, ↓reduceIte] at hBody
                          have hCf := ok_val_inj hBody; subst hCf; trivial
                        · simp only [hOob, Bool.false_eq_true, ↓reduceIte] at hBody
                          rw [Bool.or_eq_true] at hOob
                          have hNotVal9Gt : ¬ (val9 > Slice.len noteBytes) := fun hGt =>
                            hOob (Or.inr (decide_eq_true hGt))
                          have hVal9Le : val9.val ≤ noteBytes.val.length := by
                            have hLenVal : (Slice.len noteBytes).val = noteBytes.val.length := by
                              simp [Slice.len]
                            have hNotGtVal : ¬ (val9.val > (Slice.len noteBytes).val) := by
                              simpa [gt_iff_lt, UScalar.lt_equiv] using hNotVal9Gt
                            omega
                          obtain ⟨b, _, hBody⟩ := rustm_bind_eq_ok hBody
                          by_cases hMatch : (val4 = NT_GNU_BUILD_ID) && b
                          · simp only [hMatch, ↓reduceIte] at hBody
                            have hCf := ok_val_inj hBody; subst hCf
                            unfold SpanInBounds
                            omega
                          · simp only [hMatch, Bool.false_eq_true, ↓reduceIte] at hBody
                            obtain ⟨o10, _, hBody⟩ := rustm_bind_eq_ok hBody
                            cases o10 with
                            | none =>
                              simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                              have hCf := ok_val_inj hBody; subst hCf; trivial
                            | some val10 =>
                              simp only [option_try_branch_some, bind_ok] at hBody
                              obtain ⟨o11, hAdd11, hBody⟩ := rustm_bind_eq_ok hBody
                              cases o11 with
                              | none =>
                                simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                                have hCf := ok_val_inj hBody; subst hCf; trivial
                              | some val11 =>
                                simp only [option_try_branch_some, bind_ok] at hBody
                                have hVal11 := checked_add_usize_some hAdd11
                                have hCf := ok_val_inj hBody; subst hCf
                                exact ⟨hCursorLt, by omega⟩
  · simp only [hLt, ↓reduceIte] at hBody
    have hCf := ok_val_inj hBody; subst hCf; trivial

private theorem parse_gnu_build_id_span_with_loop_in_bounds
    (noteBytes : Slice Std.U8) (endian : Endian) (align : Std.Usize) :
    ∀ (remaining : Nat) (cursor : Std.Usize) (start len : Std.Usize),
      noteBytes.val.length - cursor.val = remaining →
      parse_gnu_build_id_span_with_loop noteBytes endian align cursor = ok (some (start, len)) →
      SpanInBounds noteBytes.val start len := by
  intro remaining
  induction remaining using Nat.strong_induction_on with
  | h rem ih =>
    intro cursor start len hRem hOk
    unfold parse_gnu_build_id_span_with_loop at hOk
    rw [loop] at hOk
    obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hOk
    have hSpec := parse_gnu_build_id_span_with_body_spec noteBytes endian align cursor cf hBody
    cases cf with
    | done res =>
      have hResEq : res = some (start, len) := ok_val_inj hAfter
      subst hResEq
      exact hSpec
    | cont nextCursor =>
      have ⟨hCursorLt, hStep⟩ := hSpec
      have hStrict : noteBytes.val.length - nextCursor.val < rem := by omega
      exact ih (noteBytes.val.length - nextCursor.val) hStrict nextCursor start len rfl hAfter

/-- **ELF GNU Build-ID Span Bounds Theorem (General Endian/Alignment)**:
    Whenever Hax-extracted `exe_identity.parse_gnu_build_id_span_with` returns
    `ok (some (start, len))`, the span lies strictly within `noteBytes`
    (`start + len ≤ noteBytes.length`). -/
theorem parse_gnu_build_id_span_with_in_bounds
    (noteBytes : Slice Std.U8) (endian : Endian) (align : Std.Usize)
    (start len : Std.Usize)
    (hOk : parse_gnu_build_id_span_with noteBytes endian align = ok (some (start, len))) :
    SpanInBounds noteBytes.val start len :=
  parse_gnu_build_id_span_with_loop_in_bounds noteBytes endian align
    noteBytes.val.length 0#usize start len (by simp) hOk

/-- **ELF GNU Build-ID Span Bounds Theorem**: Whenever Hax-extracted
    `exe_identity.parse_gnu_build_id_span` returns `ok (some (start, len))`,
    `start + len ≤ noteBytes.length`. -/
theorem parse_gnu_build_id_span_in_bounds
    (noteBytes : Slice Std.U8) (start len : Std.Usize)
    (hOk : parse_gnu_build_id_span noteBytes = ok (some (start, len))) :
    SpanInBounds noteBytes.val start len := by
  unfold parse_gnu_build_id_span at hOk
  exact parse_gnu_build_id_span_with_in_bounds noteBytes Endian.Little 4#usize start len hOk

private theorem parse_macho_uuid_span_body_spec
    (commands : Slice Std.U8) (endian : Endian) (ncmds : Std.U32)
    (cursor : Std.Usize) (idx : Std.U32)
    (cf : ControlFlow (Std.Usize × Std.U32) (Option (Std.Usize × Std.Usize)))
    (hBody : parse_macho_uuid_span_loop.body commands endian ncmds cursor idx = ok cf) :
    match cf with
    | ControlFlow.done (some (start, len)) =>
        len.val = 16 ∧ SpanInBounds commands.val start len
    | ControlFlow.done none => True
    | ControlFlow.cont (_, nextIdx) =>
        idx.val < ncmds.val ∧ nextIdx.val = idx.val + 1 := by
  unfold parse_macho_uuid_span_loop.body at hBody
  by_cases hLt : idx < ncmds
  · simp only [hLt, ↓reduceIte] at hBody
    have hIdxLt : idx.val < ncmds.val := by simpa [UScalar.lt_equiv] using hLt
    obtain ⟨o0, _, hBody⟩ := rustm_bind_eq_ok hBody
    cases o0 with
    | none =>
      simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
      have hCf := ok_val_inj hBody; subst hCf; trivial
    | some val0 =>
      simp only [option_try_branch_some, bind_ok] at hBody
      obtain ⟨o1, _, hBody⟩ := rustm_bind_eq_ok hBody
      cases o1 with
      | none =>
        simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
        have hCf := ok_val_inj hBody; subst hCf; trivial
      | some val1 =>
        simp only [option_try_branch_some, bind_ok] at hBody
        obtain ⟨o2, _, hBody⟩ := rustm_bind_eq_ok hBody
        cases o2 with
        | none =>
          simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
          have hCf := ok_val_inj hBody; subst hCf; trivial
        | some val2 =>
          simp only [option_try_branch_some, lift, bind_ok] at hBody
          by_cases hUuid : val0 = LC_UUID
          · simp only [hUuid, ↓reduceIte] at hBody
            obtain ⟨o3, _, hBody⟩ := rustm_bind_eq_ok hBody
            cases o3 with
            | none =>
              simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
              have hCf := ok_val_inj hBody; subst hCf; trivial
            | some val3 =>
              simp only [option_try_branch_some, bind_ok] at hBody
              obtain ⟨o4, hAdd4, hBody⟩ := rustm_bind_eq_ok hBody
              cases o4 with
              | none =>
                simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                have hCf := ok_val_inj hBody; subst hCf; trivial
              | some val4 =>
                simp only [option_try_branch_some, bind_ok] at hBody
                unfold core.slice.Slice.len rust_primitives.slice.slice_length at hBody
                simp only [bind_ok] at hBody
                by_cases hLe : val4 ≤ Slice.len commands
                · simp only [hLe, ↓reduceIte] at hBody
                  have hCf := ok_val_inj hBody; subst hCf
                  have hVal4 := checked_add_usize_some hAdd4
                  have h16 : (16#usize : Std.Usize).val = 16 := by
                    rcases System.Platform.numBits_eq with hBits | hBits <;> simp [UScalar.val, hBits]
                  have hLeVal : val4.val ≤ commands.val.length := by
                    simpa [UScalar.le_equiv, Slice.len] using hLe
                  exact ⟨h16, by unfold SpanInBounds; omega⟩
                · simp only [hLe, ↓reduceIte] at hBody
                  have hCf := ok_val_inj hBody; subst hCf; trivial
          · simp only [hUuid, ↓reduceIte] at hBody
            by_cases hStepSmall : UScalar.cast .Usize val2 < 8#usize
            · simp only [hStepSmall, ↓reduceIte] at hBody
              have hCf := ok_val_inj hBody; subst hCf; trivial
            · simp only [hStepSmall, ↓reduceIte] at hBody
              obtain ⟨o3, _, hBody⟩ := rustm_bind_eq_ok hBody
              cases o3 with
              | none =>
                simp only [option_try_branch_none, option_from_residual, bind_ok] at hBody
                have hCf := ok_val_inj hBody; subst hCf; trivial
              | some val3 =>
                simp only [option_try_branch_some, bind_ok] at hBody
                obtain ⟨nextIdx, hSat, hBody⟩ := rustm_bind_eq_ok hBody
                have hNextIdxVal : nextIdx.val = idx.val + 1 := by
                  simp only [core.num.U32.saturating_add,
                    rust_primitives.arithmetic.saturating_add_u32] at hSat
                  have hEq := ok_val_inj hSat
                  have hN : ncmds.val < 2 ^ 32 := ncmds.hBounds
                  have h1 : (1#u32 : Std.U32).val = 1 := by decide
                  rw [← hEq]
                  change (BitVec.ofNat UScalarTy.U32.numBits
                    (min (UScalar.max UScalarTy.U32) (idx.val + (1#u32).val))).toNat = idx.val + 1
                  rw [BitVec.toNat_ofNat, h1]
                  have hMax32 : UScalar.max UScalarTy.U32 = 2 ^ 32 - 1 := by
                    simp [UScalar.max_UScalarTy_U32_eq, U32.max, U32.numBits]
                  have hBits32 : UScalarTy.U32.numBits = 32 := rfl
                  rw [hMax32, hBits32]
                  rw [Nat.min_eq_right (by omega)]
                  exact Nat.mod_eq_of_lt (by omega)
                have hCf := ok_val_inj hBody; subst hCf
                exact ⟨hIdxLt, hNextIdxVal⟩
  · simp only [hLt, ↓reduceIte] at hBody
    have hCf := ok_val_inj hBody; subst hCf; trivial

private theorem parse_macho_uuid_span_loop_in_bounds
    (commands : Slice Std.U8) (endian : Endian) (ncmds : Std.U32) :
    ∀ (remaining : Nat) (cursor : Std.Usize) (idx : Std.U32) (start len : Std.Usize),
      ncmds.val - idx.val = remaining →
      parse_macho_uuid_span_loop commands endian ncmds cursor idx = ok (some (start, len)) →
      len.val = 16 ∧ SpanInBounds commands.val start len := by
  intro remaining
  induction remaining with
  | zero =>
    intro cursor idx start len hRem hOk
    unfold parse_macho_uuid_span_loop at hOk
    rw [loop] at hOk
    obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hOk
    have hSpec := parse_macho_uuid_span_body_spec commands endian ncmds cursor idx cf hBody
    cases cf with
    | done res =>
      have hResEq : res = some (start, len) := ok_val_inj hAfter
      subst hResEq
      exact hSpec
    | cont nextState =>
      rcases nextState with ⟨nextCursor, nextIdx⟩
      omega
  | succ prevRem ih =>
    intro cursor idx start len hRem hOk
    unfold parse_macho_uuid_span_loop at hOk
    rw [loop] at hOk
    obtain ⟨cf, hBody, hAfter⟩ := rustm_bind_eq_ok hOk
    have hSpec := parse_macho_uuid_span_body_spec commands endian ncmds cursor idx cf hBody
    cases cf with
    | done res =>
      have hResEq : res = some (start, len) := ok_val_inj hAfter
      subst hResEq
      exact hSpec
    | cont nextState =>
      rcases nextState with ⟨nextCursor, nextIdx⟩
      have ⟨_, hNextIdx⟩ := hSpec
      exact ih nextCursor nextIdx start len (by omega) hAfter

/-- **Mach-O `LC_UUID` Span Bounds Theorem**: Whenever Hax-extracted
    `exe_identity.parse_macho_uuid_span` returns `ok (some (start, len))`,
    `len = 16` and `start + len ≤ commands.length`. -/
theorem parse_macho_uuid_span_in_bounds
    (commands : Slice Std.U8) (endian : Endian) (ncmds : Std.U32)
    (start len : Std.Usize)
    (hOk : parse_macho_uuid_span commands endian ncmds = ok (some (start, len))) :
    len.val = 16 ∧ SpanInBounds commands.val start len := by
  unfold parse_macho_uuid_span at hOk
  obtain ⟨maxCmds, _, hOk⟩ := rustm_bind_eq_ok hOk
  by_cases hGt : ncmds > maxCmds
  · simp only [hGt, ↓reduceIte] at hOk
    exact False.elim (ok_none_ne_some hOk)
  · simp only [hGt, ↓reduceIte] at hOk
    exact parse_macho_uuid_span_loop_in_bounds commands endian ncmds
      ncmds.val 0#usize 0#u32 start len (by simp) hOk

end BuriKernel.Verification.ExeIdentity
