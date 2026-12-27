import BuriKernel.Verification.OpenTableSpec
import BuriKernel.Verification.ExhaustivenessProofs

/-!
# First-Principles Soundness Proofs for Buri's Open-Addressing Table Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.open_table.*`), which is called directly by
`cli/src/commands/lint.rs::Spellings`:

1. `table_capacity_has_spare_slot`: for any `names` below overflow
   (`2 * names.val < Usize.max`), `table_capacity names` terminates and returns
   a power-of-two capacity `cap` strictly greater than `names`, guaranteeing at
   least one empty slot in the open-addressing table.
2. `probe_slot_terminates_and_in_bounds`: bounded linear probing always
   terminates and returns either `none` or `some idx` with `idx.val < slots.len`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.open_table
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.OpenTable

private theorem usize_max_eq_pow : Usize.max = 2 ^ UScalarTy.Usize.numBits - 1 := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

private theorem uscalar_max_usize_eq : UScalar.max .Usize = Usize.max := by
  rcases System.Platform.numBits_eq with hBits | hBits <;>
    simp [UScalar.max, Usize.max, UScalarTy.numBits, Usize.numBits, hBits]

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

private theorem usize_saturating_add_one_eq (x : Std.Usize) (hLt : x.val < Usize.max) :
    ∃ y : Std.Usize,
      core.num.Usize.saturating_add x 1#usize = ok y ∧
      y.val = x.val + 1 := by
  refine ⟨UScalar.saturating_add x 1#usize, saturating_add_usize_eq x 1#usize, ?_⟩
  exact saturating_add_one_val x hLt

private theorem usize_checked_add_double_some (x : Std.Usize) (hDouble : x.val + x.val ≤ Usize.max) :
    ∃ y : Std.Usize,
      core.num.Usize.checked_add x x = ok (some y) ∧
      y.val = x.val + x.val := by
  unfold core.num.Usize.checked_add core.num.Usize.overflowing_add
  unfold rust_primitives.arithmetic.overflowing_add_usize
  rw [bind_ok]
  have hSpec := UScalar.overflowing_add_eq x x
  dsimp only at hSpec
  have hNotOv : ¬ (x.val + x.val > UScalar.max .Usize) := by
    rw [uscalar_max_usize_eq]
    omega
  simp only [hNotOv, ↓reduceIte] at hSpec
  rcases hSpec with ⟨hVal, hFlag⟩
  refine ⟨(UScalar.overflowing_add x x).1, ?_, hVal⟩
  change (if (UScalar.overflowing_add x x).2 = true then ok none
    else ok (some (UScalar.overflowing_add x x).1)) = _
  rw [hFlag]
  simp

private theorem table_capacity_loop_unfold (min_slots cap : Std.Usize) (growing : Bool) :
    table_capacity_loop min_slots cap growing =
      (do
        let r ← table_capacity_loop.body min_slots cap growing
        match r with
        | ControlFlow.cont x => table_capacity_loop min_slots x.1 x.2
        | ControlFlow.done res => ok res) := by
  conv_lhs => unfold table_capacity_loop; rw [loop]
  congr 1
  funext r
  cases r with
  | cont x => cases x; rfl
  | done res => rfl

private theorem table_capacity_loop_sound
    (min_slots : Std.Usize)
    (hBound : 2 * min_slots.val ≤ Usize.max + 1) :
    ∀ (remaining : Nat) (cap : Std.Usize),
      min_slots.val - cap.val = remaining →
      IsPowerOfTwo cap.val →
      1 ≤ cap.val →
      ∃ res : Std.Usize,
        table_capacity_loop min_slots cap true = ok res ∧
        IsPowerOfTwo res.val ∧
        min_slots.val ≤ res.val := by
  intro remaining
  induction remaining using Nat.strong_induction_on with
  | _ remaining ih =>
    intro cap hRem hPow hPos
    rw [table_capacity_loop_unfold]
    unfold table_capacity_loop.body
    by_cases hLt : cap < min_slots
    · have hCapLt : cap.val < min_slots.val := by simpa [UScalar.lt_equiv] using hLt
      have hDoubleLe : cap.val + cap.val ≤ Usize.max := by omega
      rcases usize_checked_add_double_some cap hDoubleLe with ⟨next, hAdd, hNextVal⟩
      simp only [↓reduceIte, hLt, hAdd, bind_ok]
      have hNextPow : IsPowerOfTwo next.val := by
        rcases hPow with ⟨k, hk⟩
        refine ⟨k + 1, ?_⟩
        rw [hNextVal, hk, Nat.pow_succ]
        omega
      have hNextPos : 1 ≤ next.val := by omega
      have hDec : min_slots.val - next.val < remaining := by omega
      exact ih (min_slots.val - next.val) hDec next rfl hNextPow hNextPos
    · have hCapGe : min_slots.val ≤ cap.val := by
        have hNotLt : ¬ (cap.val < min_slots.val) := by simpa [UScalar.lt_equiv] using hLt
        omega
      simp only [↓reduceIte, hLt, bind_ok]
      exact ⟨cap, rfl, hPow, hCapGe⟩

/-- For any `names` below the half-address-space overflow threshold
    (`2 * names.val < Usize.max`), `table_capacity names` terminates and returns
    a power-of-two capacity strictly greater than `names`, guaranteeing at least
    one empty slot in the open-addressing table. -/
theorem table_capacity_has_spare_slot (names : Std.Usize)
    (hNoOverflow : 2 * names.val < Usize.max) :
    ∃ cap : Std.Usize,
      table_capacity names = ok cap ∧
      IsPowerOfTwo cap.val ∧
      names.val < cap.val := by
  unfold table_capacity
  have hNamesLt : names.val < Usize.max := by omega
  rcases usize_saturating_add_one_eq names hNamesLt with ⟨min_slots, hSat, hMinVal⟩
  rw [hSat, bind_ok]
  have hBound : 2 * min_slots.val ≤ Usize.max + 1 := by omega
  have hOneVal : (1#usize : Std.Usize).val = 1 := by decide
  have hPow1 : IsPowerOfTwo (1#usize : Std.Usize).val := ⟨0, by rw [hOneVal]; rfl⟩
  have hPos1 : 1 ≤ (1#usize : Std.Usize).val := by omega
  rcases table_capacity_loop_sound min_slots hBound (min_slots.val - (1#usize : Std.Usize).val)
      1#usize rfl hPow1 hPos1 with ⟨cap, hLoop, hPow, hGe⟩
  exact ⟨cap, hLoop, hPow, by omega⟩

private theorem byte_eq_at_total
    (source : Slice Std.U8) (start_idx : Std.Usize) (targetName : Slice Std.U8) (i : Std.Usize) :
    ∃ b : Bool, byte_eq_at source start_idx targetName i = ok b := by
  unfold byte_eq_at
  rcases slice_get_cases targetName i with ⟨hIn1, hGet1⟩ | ⟨_, hGet1⟩
  · rw [hGet1, bind_ok]
    dsimp only
    unfold core.num.Usize.wrapping_add rust_primitives.arithmetic.wrapping_add_usize
    rw [bind_ok]
    rcases slice_get_cases source (start_idx.wrapping_add i) with ⟨hIn2, hGet2⟩ | ⟨_, hGet2⟩
    · rw [hGet2, bind_ok]
      exact ⟨_, rfl⟩
    · rw [hGet2, bind_ok]
      exact ⟨false, rfl⟩
  · rw [hGet1, bind_ok]
    exact ⟨false, rfl⟩

private theorem span_equals_loop_unfold
    (source : Slice Std.U8) (targetName : Slice Std.U8) (start_idx i : Std.Usize) (eq : Bool) :
    span_equals_loop source targetName start_idx i eq =
      (do
        let r ← span_equals_loop.body source targetName start_idx i eq
        match r with
        | ControlFlow.cont x => span_equals_loop source targetName start_idx x.1 x.2
        | ControlFlow.done res => ok res) := by
  conv_lhs => unfold span_equals_loop; rw [loop]
  congr 1
  funext r
  cases r with
  | cont x => cases x; rfl
  | done res => rfl

private theorem span_equals_loop_total
    (source : Slice Std.U8) (targetName : Slice Std.U8) (start_idx : Std.Usize) :
    ∀ (remaining : Nat) (i : Std.Usize) (eq : Bool),
      targetName.val.length - i.val = remaining →
      ∃ b : Bool, span_equals_loop source targetName start_idx i eq = ok b := by
  intro remaining
  induction remaining with
  | zero =>
    intro i eq hRem
    rw [span_equals_loop_unfold]
    unfold span_equals_loop.body
    cases eq
    · exact ⟨false, by simp⟩
    · have hNotLt : ¬ (i < Slice.len targetName) := by
        simp only [UScalar.lt_equiv]
        have hLenVal : (Slice.len targetName).val = targetName.val.length := Slice.len_val targetName
        omega
      refine ⟨true, ?_⟩
      simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length,
        hNotLt, bind_ok]
  | succ k ih =>
    intro i eq hRem
    rw [span_equals_loop_unfold]
    unfold span_equals_loop.body
    cases eq
    · exact ⟨false, by simp⟩
    · have hLenVal : (Slice.len targetName).val = targetName.val.length := Slice.len_val targetName
      have hLt : i < Slice.len targetName := by
        simp only [UScalar.lt_equiv]
        omega
      have hILtMax : i.val < Usize.max := by
        have hLenLt := (Slice.len targetName).hBounds
        have hMaxEq := usize_max_eq_pow
        omega
      rcases byte_eq_at_total source start_idx targetName i with ⟨eq1, hByte⟩
      rcases usize_saturating_add_one_eq i hILtMax with ⟨i2, hAdd, hI2Val⟩
      simp only [↓reduceIte, core.slice.Slice.len, rust_primitives.slice.slice_length,
        hLt, hByte, hAdd, bind_ok]
      exact ih i2 eq1 (by omega)

private theorem span_equals_total
    (source : Slice Std.U8) (start end_ : Std.U32) (targetName : Slice Std.U8) :
    ∃ b : Bool, span_equals source start end_ targetName = ok b := by
  unfold span_equals
  simp only [lift, bind_ok]
  split
  · exact ⟨false, rfl⟩
  · unfold core.num.Usize.wrapping_sub rust_primitives.arithmetic.wrapping_sub_usize
    simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
    split
    · exact ⟨false, rfl⟩
    · exact span_equals_loop_total source targetName (UScalar.cast .Usize start)
        (targetName.val.length - (0#usize : Std.Usize).val) 0#usize true rfl

private theorem probe_slot_loop_unfold
    (source : Slice Std.U8) (slots : Slice SpanSlot) (targetName : Slice Std.U8)
    (cap mask at_ steps : Std.Usize) (found : Option Std.Usize) (active : Bool) :
    probe_slot_loop source slots targetName cap mask at_ steps found active =
      (do
        let r ← probe_slot_loop.body source slots targetName cap mask at_ steps found active
        match r with
        | ControlFlow.cont x =>
            probe_slot_loop source slots targetName cap mask x.1 x.2.1 x.2.2.1 x.2.2.2
        | ControlFlow.done res => ok res) := by
  conv_lhs => unfold probe_slot_loop; rw [loop]
  congr 1
  funext r
  cases r with
  | cont x => rcases x with ⟨a, b, c, d⟩; rfl
  | done res => rfl

private theorem probe_slot_loop_inactive
    (source : Slice Std.U8) (slots : Slice SpanSlot) (targetName : Slice Std.U8)
    (cap mask at_ steps : Std.Usize) (found : Option Std.Usize) :
    probe_slot_loop source slots targetName cap mask at_ steps found false = ok found := by
  rw [probe_slot_loop_unfold]
  unfold probe_slot_loop.body
  simp

private theorem probe_slot_loop_terminates_and_in_bounds
    (source : Slice Std.U8) (slots : Slice SpanSlot) (targetName : Slice Std.U8)
    (cap mask : Std.Usize) (hCap : cap.val = slots.val.length) :
    ∀ (remaining : Nat) (at_ steps : Std.Usize) (found : Option Std.Usize) (active : Bool),
      cap.val - steps.val = remaining →
      ProbeResultInBounds slots.val.length found →
      ∃ res : Option Std.Usize,
        probe_slot_loop source slots targetName cap mask at_ steps found active = ok res ∧
        ProbeResultInBounds slots.val.length res := by
  intro remaining
  induction remaining with
  | zero =>
    intro at_ steps found active hRem hFound
    cases active
    · exact ⟨found, probe_slot_loop_inactive .., hFound⟩
    · rw [probe_slot_loop_unfold]
      unfold probe_slot_loop.body
      have hNotLt : ¬ (steps < cap) := by
        simp only [UScalar.lt_equiv]
        omega
      simp [hNotLt]
      exact hFound
  | succ k ih =>
    intro at_ steps found active hRem hFound
    cases active
    · exact ⟨found, probe_slot_loop_inactive .., hFound⟩
    · rw [probe_slot_loop_unfold]
      unfold probe_slot_loop.body
      have hLt : steps < cap := by
        simp only [UScalar.lt_equiv]
        omega
      simp only [↓reduceIte, hLt]
      rcases slice_get_cases slots at_ with ⟨hAtIn, hGet⟩ | ⟨_, hGet⟩
      · rw [hGet, bind_ok]
        set slot := slots.val[at_.val]'hAtIn
        by_cases hEmpty : slot.end = 0#u32
        · simp only [hEmpty, ↓reduceIte, bind_ok]
          refine ⟨some at_, ?_, hAtIn⟩
          exact probe_slot_loop_inactive source slots targetName cap mask at_ steps (some at_)
        · simp only [hEmpty, ↓reduceIte]
          rcases span_equals_total source slot.start slot.end targetName with ⟨b, hEq⟩
          rw [hEq, bind_ok]
          cases b
          · simp only [Bool.false_eq_true, ↓reduceIte]
            have hStepsLtMax : steps.val < Usize.max := by
              have hCapLt := cap.hBounds
              have hMaxEq := usize_max_eq_pow
              omega
            rcases usize_saturating_add_one_eq steps hStepsLtMax with ⟨steps1, hAdd, hSteps1Val⟩
            unfold core.num.Usize.wrapping_add rust_primitives.arithmetic.wrapping_add_usize
            simp only [lift, hAdd, bind_ok]
            exact ih (UScalar.wrapping_add at_ 1#usize &&& mask) steps1 found true (by omega) hFound
          · simp only [↓reduceIte, bind_ok]
            refine ⟨some at_, ?_, hAtIn⟩
            exact probe_slot_loop_inactive source slots targetName cap mask at_ steps (some at_)
      · rw [hGet, bind_ok]
        simp only [bind_ok]
        refine ⟨found, ?_, hFound⟩
        exact probe_slot_loop_inactive source slots targetName cap mask at_ steps found

/-- Bounded linear probing always terminates and returns either `none` or
    `some idx` with `idx.val < slots.val.length`. -/
theorem probe_slot_terminates_and_in_bounds
    (source : Slice Std.U8) (slots : Slice SpanSlot)
    (targetName : Slice Std.U8) (start_slot : Std.Usize) :
    ∃ res : Option Std.Usize,
      probe_slot source slots targetName start_slot = ok res ∧
      ProbeResultInBounds slots.val.length res := by
  unfold probe_slot
  simp only [core.slice.Slice.len, rust_primitives.slice.slice_length, bind_ok]
  by_cases hZero : Slice.len slots = 0#usize
  · simp [hZero, ProbeResultInBounds]
  · unfold core.num.Usize.saturating_sub rust_primitives.arithmetic.saturating_sub_usize
    simp only [hZero, ↓reduceIte, lift, bind_ok]
    exact probe_slot_loop_terminates_and_in_bounds
      source slots targetName (Slice.len slots) (UScalar.saturating_sub (Slice.len slots) 1#usize)
      (Slice.len_val slots)
      ((Slice.len slots).val - (0#usize : Std.Usize).val)
      (start_slot &&& UScalar.saturating_sub (Slice.len slots) 1#usize)
      0#usize none true rfl trivial

end BuriKernel.Verification.OpenTable
