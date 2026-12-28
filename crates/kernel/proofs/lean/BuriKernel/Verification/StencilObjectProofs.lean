import BuriKernel.Verification.StencilObjectSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's Stencil Object Kernel

Every theorem below proves properties directly on the **Rust code extracted by
Hax/Aeneas** (`buri_kernel.stencil_object.*`), called directly by
`crates/stencil/src/compiler/backend/stencil/{elf,object,elfobj,machobj}.rs`:

1. `encode_macho_reloc_info_disjoint_fields`: recovers exact `symbol_num`,
   `pcrel`, `length`, `extern_`, and `kind` with zero bitfield aliasing.
2. `fits_macho_addend_sound`: exact equivalence with `0 ≤ addend ≤ 0x7fffff`.
3. `encode_elf64_rela_info_disjoint`: recovers exact `sym` and `r_type`.
4. `checked_table_span_in_bounds`: overflow-free `(start, size)` satisfying
   `start + size ≤ file_len`.
5. `checked_macho_cmd_step_progress`: strict forward progress `pos + 8 ≤ next`
   and end bound `next ≤ endPos`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.stencil_object
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.StencilObject

private theorem ok_val_inj {α : Type _} {a b : α}
    (hEq : (ok a : RustM α) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem ok_option_some_inj {α : Type _} {a b : α}
    (hEq : (ok (some a) : RustM (Option α)) = ok (some b)) : a = b :=
  Option.some.inj (ok_val_inj hEq)

private theorem option_try_branch_some {α : Type _} (x : α) :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (some x) =
      ok (core.ops.control_flow.ControlFlow.Continue x) := rfl

private theorem option_try_branch_none {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitTry.branch (none : Option α) =
      ok (core.ops.control_flow.ControlFlow.Break (none : Option core.convert.Infallible)) := rfl

private theorem option_from_residual {α : Type _} :
    core.option.Option.Insts.CoreOpsTry_traitFromResidualOptionNever.from_residual α
      (none : Option core.convert.Infallible) = ok (none : Option α) := rfl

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

private theorem checked_add_u64_some {x y z : Std.U64}
    (hAdd : core.num.U64.checked_add x y = ok (some z)) :
    z.val = x.val + y.val := by
  simp only [core.num.U64.checked_add, core.num.U64.overflowing_add,
    rust_primitives.arithmetic.overflowing_add_u64] at hAdd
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

private theorem checked_mul_u64_some {x y z : Std.U64}
    (hMul : core.num.U64.checked_mul x y = ok (some z)) :
    z.val = x.val * y.val := by
  simp only [core.num.U64.checked_mul, core.num.U64.overflowing_mul,
    rust_primitives.arithmetic.overflowing_mul_u64] at hMul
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

private theorem bv_macho_reloc_info_disjoint
    (symBv lenBv kindBv pcrelBv extBv : BitVec 32)
    (hSym : symBv < 0x01000000#32)
    (hLen : lenBv < 4#32)
    (hKind : kindBv < 16#32)
    (hPcrel : pcrelBv = 0#32 ∨ pcrelBv = 1#32)
    (hExt : extBv = 0#32 ∨ extBv = 1#32) :
    let word : BitVec 32 :=
      (((symBv ||| (pcrelBv <<< 24)) ||| (lenBv <<< 25)) ||| (extBv <<< 27)) ||| (kindBv <<< 28)
    (word &&& 0x00ffffff#32) = symBv ∧
    ((word >>> 24) &&& 1#32) = pcrelBv ∧
    ((word >>> 25) &&& 3#32) = lenBv ∧
    ((word >>> 27) &&& 1#32) = extBv ∧
    ((word >>> 28) &&& 0xf#32) = kindBv := by
  rcases hPcrel with rfl | rfl <;> rcases hExt with rfl | rfl <;> bv_decide

private theorem bv_elf64_rela_info_disjoint (symBv rTypeBv : BitVec 32) :
    let info : BitVec 64 := (symBv.setWidth 64 <<< 32) ||| rTypeBv.setWidth 64
    (info >>> 32).truncate 32 = symBv ∧
    info.truncate 32 = rTypeBv := by
  simp only [BitVec.truncate]
  bv_decide

/-- **Theorem 1 (`encode_macho_reloc_info_disjoint_fields`)**:
    Whenever `encode_macho_reloc_info` returns `ok (some word)`, all five
    Mach-O `relocation_info` bitfields are strictly in range and recover their
    exact input values with zero bitfield aliasing. -/
theorem encode_macho_reloc_info_disjoint_fields
    (symbolNum : Std.U32) (pcrel : Bool) (length : Std.U32)
    (extern_ : Bool) (kind : Std.U32) (word : Std.U32)
    (hEnc : encode_macho_reloc_info symbolNum pcrel length extern_ kind = ok (some word)) :
    MachoRelocInfoValid symbolNum pcrel length extern_ kind word := by
  unfold encode_macho_reloc_info at hEnc
  have hShl1 : (1#u32 <<< 24#i32) = ok (0x01000000#u32) := by
    simp only [HShiftLeft.hShiftLeft, UScalar.shiftLeft_IScalar, UScalar.shiftLeft]
    rfl
  rw [hShl1] at hEnc
  simp only [bind_ok] at hEnc
  split at hEnc
  · cases ok_val_inj hEnc
  · rename_i hBad
    simp only [Bool.or_eq_true, decide_eq_true_eq, not_or] at hBad
    have hSymLt : symbolNum.val < 2 ^ 24 := by
      have h1 : ¬ (0x01000000 ≤ symbolNum.val) := hBad.1.1
      omega
    have hLenLt : length.val < 4 := by
      have h2 : ¬ (4 ≤ length.val) := hBad.1.2
      omega
    have hKindLt : kind.val < 16 := by
      have h3 : ¬ (16 ≤ kind.val) := hBad.2
      omega
    have hSymBv : symbolNum.bv < 0x01000000#32 := by
      rw [BitVec.lt_def]; simpa using hSymLt
    have hLenBv : length.bv < 4#32 := by
      rw [BitVec.lt_def]; simpa using hLenLt
    have hKindBv : kind.bv < 16#32 := by
      rw [BitVec.lt_def]; simpa using hKindLt
    obtain ⟨pcrelBit, hPcrelOk, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨externBit, hExtOk, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i1, hI1, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i2, hI2, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i3, hI3, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i4, hI4, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i5, hI5, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i6, hI6, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i7, hI7, hEnc⟩ := rustm_bind_eq_ok hEnc
    obtain ⟨i8, hI8, hEnc⟩ := rustm_bind_eq_ok hEnc
    have hI2Eq : i2 = symbolNum ||| i1 := (ok_val_inj hI2).symm
    have hI4Eq : i4 = i2 ||| i3 := (ok_val_inj hI4).symm
    have hI6Eq : i6 = i4 ||| i5 := (ok_val_inj hI6).symm
    have hI8Eq : i8 = i6 ||| i7 := (ok_val_inj hI8).symm
    have hWordEq : word = (((symbolNum ||| i1) ||| i3) ||| i5) ||| i7 := by
      rw [← ok_option_some_inj hEnc, hI8Eq, hI6Eq, hI4Eq, hI2Eq]
    have hPcrelEq : pcrelBit.bv = (if pcrel then 1#32 else 0#32) := by
      cases pcrel with
      | true =>
        simp only [↓reduceIte] at hPcrelOk ⊢
        have h := ok_val_inj hPcrelOk; subst h; rfl
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hPcrelOk ⊢
        have h := ok_val_inj hPcrelOk; subst h; rfl
    have hExtEq : externBit.bv = (if extern_ then 1#32 else 0#32) := by
      cases extern_ with
      | true =>
        simp only [↓reduceIte] at hExtOk ⊢
        have h := ok_val_inj hExtOk; subst h; rfl
      | false =>
        simp only [Bool.false_eq_true, ↓reduceIte] at hExtOk ⊢
        have h := ok_val_inj hExtOk; subst h; rfl
    have hI1Bv : i1.bv = pcrelBit.bv <<< 24 := by
      simp only [HShiftLeft.hShiftLeft, UScalar.shiftLeft_IScalar, UScalar.shiftLeft] at hI1
      have h := ok_val_inj hI1; subst h; rfl
    have hI3Bv : i3.bv = length.bv <<< 25 := by
      simp only [HShiftLeft.hShiftLeft, UScalar.shiftLeft_IScalar, UScalar.shiftLeft] at hI3
      have h := ok_val_inj hI3; subst h; rfl
    have hI5Bv : i5.bv = externBit.bv <<< 27 := by
      simp only [HShiftLeft.hShiftLeft, UScalar.shiftLeft_IScalar, UScalar.shiftLeft] at hI5
      have h := ok_val_inj hI5; subst h; rfl
    have hI7Bv : i7.bv = kind.bv <<< 28 := by
      simp only [HShiftLeft.hShiftLeft, UScalar.shiftLeft_IScalar, UScalar.shiftLeft] at hI7
      have h := ok_val_inj hI7; subst h; rfl
    let symBv : BitVec 32 := symbolNum.bv
    let pcrelBv : BitVec 32 := pcrelBit.bv
    let lenBv : BitVec 32 := length.bv
    let extBv : BitVec 32 := externBit.bv
    let kindBv : BitVec 32 := kind.bv
    have hWordBv : word.bv =
        (((symBv ||| (pcrelBv <<< 24)) ||| (lenBv <<< 25)) |||
          (extBv <<< 27)) ||| (kindBv <<< 28) := by
      have hStep : word.bv =
          BitVec.or (BitVec.or (BitVec.or (BitVec.or symBv i1.bv) i3.bv) i5.bv) i7.bv := by
        rw [hWordEq]; simp only [UScalar.bv_or]; rfl
      rw [hStep, hI1Bv, hI3Bv, hI5Bv, hI7Bv]; rfl
    have hPcrelCases : pcrelBit.bv = 0#32 ∨ pcrelBit.bv = 1#32 := by
      rw [hPcrelEq]; cases pcrel <;> simp
    have hExtCases : externBit.bv = 0#32 ∨ externBit.bv = 1#32 := by
      rw [hExtEq]; cases extern_ <;> simp
    have hDisj := bv_macho_reloc_info_disjoint symbolNum.bv length.bv kind.bv
      pcrelBit.bv externBit.bv hSymBv hLenBv hKindBv hPcrelCases hExtCases
    rw [← hWordBv] at hDisj
    refine ⟨hSymLt, hLenLt, hKindLt, hDisj.1, ?_, hDisj.2.2.1, ?_, hDisj.2.2.2.2⟩
    · rw [hDisj.2.1, hPcrelEq]
    · rw [hDisj.2.2.2.1, hExtEq]

/-- **Theorem 2 (`fits_macho_addend_sound`)**:
    `fits_macho_addend addend` returns `true` iff `0 ≤ addend ≤ 0x7fffff`. -/
theorem fits_macho_addend_sound (addend : Std.I64) (b : Bool)
    (hFit : fits_macho_addend addend = ok b) :
    b = true ↔ MachoAddendInRange addend := by
  unfold fits_macho_addend at hFit
  have hEq := ok_val_inj hFit
  subst hEq
  unfold MachoAddendInRange
  have hMax : MAX_MACHO_ADDEND.val = 0x7fffff := by
    unfold MAX_MACHO_ADDEND; decide
  simp only [Bool.and_eq_true, decide_eq_true_eq, ge_iff_le]
  constructor
  · intro ⟨hLo, hHi⟩
    refine ⟨hLo, ?_⟩
    change addend.val ≤ MAX_MACHO_ADDEND.val at hHi
    omega
  · intro ⟨hLo, hHi⟩
    refine ⟨hLo, ?_⟩
    change addend.val ≤ MAX_MACHO_ADDEND.val
    omega

/-- **Theorem 3 (`encode_elf64_rela_info_disjoint`)**:
    `encode_elf64_rela_info sym r_type` packs `sym` in bits `63..32` and
    `r_type` in bits `31..0` with zero aliasing. -/
theorem encode_elf64_rela_info_disjoint (sym rType : Std.U32) (info : Std.U64)
    (hEnc : encode_elf64_rela_info sym rType = ok info) :
    Elf64RelaInfoValid sym rType info := by
  unfold encode_elf64_rela_info at hEnc
  obtain ⟨i, hI, hEnc⟩ := rustm_bind_eq_ok hEnc
  obtain ⟨i1, hI1, hEnc⟩ := rustm_bind_eq_ok hEnc
  obtain ⟨i2, hI2, hEnc⟩ := rustm_bind_eq_ok hEnc
  have hIEq : i = UScalar.cast .U64 sym := (ok_val_inj hI).symm
  have hI2Eq : i2 = UScalar.cast .U64 rType := (ok_val_inj hI2).symm
  have hInfoEq : info = i1 ||| i2 := (ok_val_inj hEnc).symm
  have hI1Bv : i1.bv = (sym.bv.setWidth 64) <<< 32 := by
    rw [hIEq] at hI1
    simp only [HShiftLeft.hShiftLeft, UScalar.shiftLeft_IScalar, UScalar.shiftLeft] at hI1
    have h := ok_val_inj hI1; subst h; rfl
  have hInfoBv : info.bv = ((sym.bv.setWidth 64) <<< 32) ||| rType.bv.setWidth 64 := by
    rw [hInfoEq, hI2Eq]
    simp only [UScalar.bv_or, hI1Bv]
    rfl
  unfold Elf64RelaInfoValid
  rw [hInfoBv]
  exact bv_elf64_rela_info_disjoint sym.bv rType.bv

/-- **Theorem 4 (`checked_table_span_in_bounds`)**:
    Whenever `checked_table_span offset count entry_size file_len` returns
    `ok (some (start, size))`, the multiplication and addition do not overflow
    and `start + size ≤ file_len`. -/
theorem checked_table_span_in_bounds
    (offset count entrySize : Std.U64) (fileLen : Std.Usize) (start size : Std.Usize)
    (hSpan : checked_table_span offset count entrySize fileLen = ok (some (start, size))) :
    TableSpanInBounds offset count entrySize fileLen start size := by
  unfold checked_table_span at hSpan
  obtain ⟨oMul, hMulOk, hSpan⟩ := rustm_bind_eq_ok hSpan
  cases oMul with
  | none =>
    simp only [option_try_branch_none, option_from_residual, bind_ok] at hSpan
    cases ok_val_inj hSpan
  | some sizeU64 =>
    simp only [option_try_branch_some, bind_ok] at hSpan
    have hSizeVal : sizeU64.val = count.val * entrySize.val := checked_mul_u64_some hMulOk
    obtain ⟨oAdd, hAddOk, hSpan⟩ := rustm_bind_eq_ok hSpan
    cases oAdd with
    | none =>
      simp only [option_try_branch_none, option_from_residual, bind_ok] at hSpan
      cases ok_val_inj hSpan
    | some endU64 =>
      simp only [option_try_branch_some, bind_ok] at hSpan
      have hEndVal : endU64.val = offset.val + sizeU64.val := checked_add_u64_some hAddOk
      obtain ⟨fileLenU64, hCastLen, hSpan⟩ := rustm_bind_eq_ok hSpan
      have hFileLenU64Eq : fileLenU64 = UScalar.cast .U64 fileLen := (ok_val_inj hCastLen).symm
      subst hFileLenU64Eq
      by_cases hLe : endU64 ≤ UScalar.cast .U64 fileLen
      · simp only [hLe, ↓reduceIte] at hSpan
        obtain ⟨s1, hS1, hSpan⟩ := rustm_bind_eq_ok hSpan
        obtain ⟨s2, hS2, hSpan⟩ := rustm_bind_eq_ok hSpan
        have hPair := ok_option_some_inj hSpan
        have hStartEq : start = UScalar.cast .Usize offset := by
          rw [← (Prod.mk.inj hPair).1, ← ok_val_inj hS1]
        have hSizeEq : size = UScalar.cast .Usize sizeU64 := by
          rw [← (Prod.mk.inj hPair).2, ← ok_val_inj hS2]
        have hUsizeLe64 : System.Platform.numBits ≤ 64 := by
          rcases System.Platform.numBits_eq with h32 | h64 <;> omega
        have hFileLenLtUsize : fileLen.val < 2 ^ System.Platform.numBits := fileLen.bv.isLt
        have hFileLenLt64 : fileLen.val < 2 ^ 64 := by
          have hPow : 2 ^ System.Platform.numBits ≤ 2 ^ 64 := Nat.pow_le_pow_right (by omega) hUsizeLe64
          omega
        have hFileLenCast : (UScalar.cast .U64 fileLen).val = fileLen.val := by
          change (fileLen.bv.setWidth 64).toNat = fileLen.bv.toNat
          rw [BitVec.toNat_setWidth]
          exact Nat.mod_eq_of_lt hFileLenLt64
        have hEndLeFile : endU64.val ≤ fileLen.val := by
          change endU64.val ≤ (UScalar.cast .U64 fileLen).val at hLe
          omega
        have hOffLtUsize : offset.val < 2 ^ System.Platform.numBits := by omega
        have hSizeLtUsize : sizeU64.val < 2 ^ System.Platform.numBits := by omega
        have hStartVal : start.val = offset.val := by
          rw [hStartEq]
          change (offset.bv.setWidth System.Platform.numBits).toNat = offset.bv.toNat
          rw [BitVec.toNat_setWidth]
          exact Nat.mod_eq_of_lt hOffLtUsize
        have hSizeUsizeVal : size.val = sizeU64.val := by
          rw [hSizeEq]
          change (sizeU64.bv.setWidth System.Platform.numBits).toNat = sizeU64.bv.toNat
          rw [BitVec.toNat_setWidth]
          exact Nat.mod_eq_of_lt hSizeLtUsize
        unfold TableSpanInBounds
        refine ⟨hStartVal, ?_, ?_⟩
        · rw [hSizeUsizeVal, hSizeVal]
        · rw [hStartVal, hSizeUsizeVal]; omega
      · simp only [hLe, ↓reduceIte] at hSpan
        cases ok_val_inj hSpan

/-- **Theorem 5 (`checked_macho_cmd_step_progress`)**:
    Whenever `checked_macho_cmd_step pos cmdsize endPos` returns `ok (some next)`,
    `cmdsize ≥ 8`, `next = pos + cmdsize`, `pos + 8 ≤ next`, and `next ≤ endPos`. -/
theorem checked_macho_cmd_step_progress
    (pos cmdsize endPos next : Std.Usize)
    (hStep : checked_macho_cmd_step pos cmdsize endPos = ok (some next)) :
    MachoCmdStepValid pos cmdsize endPos next := by
  unfold checked_macho_cmd_step at hStep
  by_cases hSmall : cmdsize < 8#usize
  · simp only [hSmall, ↓reduceIte] at hStep
    cases ok_val_inj hStep
  · simp only [hSmall, ↓reduceIte] at hStep
    have hGe8 : 8 ≤ cmdsize.val := by
      have hNotLt : ¬ (cmdsize.val < 8) := hSmall
      omega
    obtain ⟨oAdd, hAddOk, hStep⟩ := rustm_bind_eq_ok hStep
    cases oAdd with
    | none =>
      simp only [option_try_branch_none, option_from_residual, bind_ok] at hStep
      cases ok_val_inj hStep
    | some val =>
      simp only [option_try_branch_some, bind_ok] at hStep
      have hValEq : val.val = pos.val + cmdsize.val := checked_add_usize_some hAddOk
      by_cases hLe : val ≤ endPos
      · simp only [hLe, ↓reduceIte] at hStep
        have hNextEq : next = val := (ok_option_some_inj hStep).symm
        subst hNextEq
        unfold MachoCmdStepValid
        have hLeVal : next.val ≤ endPos.val := hLe
        omega
      · simp only [hLe, ↓reduceIte] at hStep
        cases ok_val_inj hStep

end BuriKernel.Verification.StencilObject
