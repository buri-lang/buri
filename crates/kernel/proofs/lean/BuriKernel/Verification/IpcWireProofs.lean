import BuriKernel.Verification.IpcWireSpec
import BuriKernel.Verification.ExhaustivenessProofs
import Std.Tactic.BVDecide

/-!
# First-Principles Soundness Proofs for Buri's IPC Wire Kernel

Every theorem below proves properties directly about the **Rust code extracted
by Hax/Aeneas** (`buri_kernel.ipc_wire.*`), which is called directly by
`cli/src/build/resident.rs` and `cli/src/build/launcher.rs`:

1. `validate_resident_field_no_nul`: `validate_resident_field bytes = ok true`
   iff no byte in `bytes` is `0x00`.
2. `asked_header_roundtrip`: `decode_asked_header (encode_asked_header header) = ok header`
   for every 21-byte `AskedHeader`.
3. `told_roundtrip`: `decode_told (encode_told frame) = ok frame` for every
   33-byte `ToldFrame` (including signed `i32` exit/error codes).
4. `asked_header_valid_fd_mask`: `validate_asked_header header fdMask = ok true`
   iff `header.tag` is `TAG_START` or `TAG_KILL` and `fdMask ≤ 7`.
5. `fd_mask_from_count_valid`: every descriptor mask produced by
   `fd_mask_from_count` satisfies `mask ≤ 7`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.ipc_wire
open BuriKernel.Verification.Exhaustiveness

namespace BuriKernel.Verification.IpcWire

private theorem ok_bool_inj {a b : Bool}
    (hEq : (ok a : RustM Bool) = ok b) : a = b := by
  have hOpt := congrArg Option.ofRustM hEq
  simpa [Option.ofRustM, RustM.match.ok] using hOpt

private theorem uscalar_eq_of_bv_eq {ty : UScalarTy} {a b : UScalar ty}
    (hBv : a.bv = b.bv) : a = b := by
  cases a; cases b; simpa using hBv

private theorem iscalar_eq_of_bv_eq {ty : IScalarTy} {a b : IScalar ty}
    (hBv : a.bv = b.bv) : a = b := by
  cases a; cases b; simpa using hBv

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

private theorem contains_nul_loop_total_and_sound (bytes : Slice Std.U8) :
    ∀ (remaining : Nat) (idx : Std.Usize) (found : Bool),
      bytes.val.length - idx.val = remaining →
      ∃ res : Bool,
        contains_nul_loop idx bytes found = ok res ∧
        (res = false ↔
          found = false ∧
          ∀ pos (hIn : pos < bytes.val.length), idx.val ≤ pos →
            (bytes.val[pos]'hIn).val ≠ 0) := by
  intro remaining
  induction remaining with
  | zero =>
    intro idx found hRem
    unfold contains_nul_loop
    rw [loop]
    unfold contains_nul_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hIn, _⟩ | ⟨_, hGet⟩
    · omega
    · rw [hGet, bind_ok]
      simp only [bind_ok]
      refine ⟨found, rfl, ?_⟩
      constructor
      · intro hF
        exact ⟨hF, fun pos hIn hGe => by omega⟩
      · rintro ⟨hF, _⟩
        exact hF
  | succ prevRem ih =>
    intro idx found hRem
    have hIn : idx.val < bytes.val.length := by omega
    have hIdxLtMax : idx.val < Usize.max := by
      have hLen := bytes.property; omega
    have hNextVal : (UScalar.saturating_add idx 1#usize).val = idx.val + 1 :=
      saturating_add_one_val idx hIdxLtMax
    unfold contains_nul_loop
    rw [loop]
    unfold contains_nul_loop.body
    dsimp only
    rcases slice_get_cases bytes idx with ⟨hInB, hGetB⟩ | ⟨hOutB, _⟩
    · rw [hGetB, bind_ok]
      dsimp only
      rw [saturating_add_usize_eq, bind_ok]
      simp only [bind_ok]
      set byte := bytes.val[idx.val]'hInB
      obtain ⟨res, hResEq, hResSpec⟩ :=
        ih (UScalar.saturating_add idx 1#usize) (found || decide (byte = 0#u8)) (by omega)
      refine ⟨res, hResEq, ?_⟩
      rw [hResSpec]
      have hZeroVal : (0#u8 : Std.U8).val = 0 := by decide
      constructor
      · rintro ⟨hOrFalse, hAfter⟩
        rw [Bool.or_eq_false_iff] at hOrFalse
        rcases hOrFalse with ⟨hFoundF, hDecF⟩
        have hNeZero : byte.val ≠ 0 := by
          intro hEq0
          have hByteEq : byte = 0#u8 := UScalar.eq_of_val_eq (by omega)
          rw [decide_eq_true hByteEq] at hDecF
          cases hDecF
        refine ⟨hFoundF, fun pos hPosIn hGe => ?_⟩
        by_cases hEq : pos = idx.val
        · subst hEq; exact hNeZero
        · exact hAfter pos hPosIn (by omega)
      · rintro ⟨hFoundF, hAll⟩
        have hNeZero : byte.val ≠ 0 := hAll idx.val hInB (Nat.le_refl _)
        have hNotEq : byte ≠ 0#u8 := by
          intro hEq
          exact hNeZero (by rw [hEq]; exact hZeroVal)
        refine ⟨by simp [hFoundF, hNotEq], fun pos hPosIn hGe => hAll pos hPosIn (by omega)⟩
    · omega

/-- **Resident Field NUL-Rejection Theorem**: Hax-extracted
    `ipc_wire.validate_resident_field` returns `ok true` if and only if no byte
    in `bytes` is `0x00`. -/
theorem validate_resident_field_no_nul (bytes : Slice Std.U8) :
    validate_resident_field bytes = ok true ↔ HasNoNulSpec bytes.val := by
  unfold validate_resident_field contains_nul HasNoNulSpec
  obtain ⟨res, hResEq, hResSpec⟩ :=
    contains_nul_loop_total_and_sound bytes bytes.val.length 0#usize false (by simp)
  rw [hResEq, bind_ok]
  constructor
  · intro hOk
    have hNotRes : (!res) = true := ok_bool_inj hOk
    have hResFalse : res = false := by cases res <;> simp_all
    have ⟨_, hAll⟩ := hResSpec.mp hResFalse
    exact fun pos hPos => hAll pos hPos (Nat.zero_le _)
  · intro hAll
    have hResFalse : res = false :=
      hResSpec.mpr ⟨rfl, fun pos hPos _ => hAll pos hPos⟩
    rw [hResFalse]
    rfl

private theorem u32_ushr_i32 (word : Std.U32) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 32) :
    (word >>> shift) = ok (UScalar.mk (ty := .U32) (word.bv >>> shift.val.toNat)) := by
  unfold HShiftRight.hShiftRight instHShiftRightUScalarIScalarRustM UScalar.shiftRight_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftRight, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 32 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem u32_shl_i32 (word : Std.U32) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 32) :
    (word <<< shift) = ok (UScalar.mk (ty := .U32) (word.bv <<< shift.val.toNat)) := by
  unfold HShiftLeft.hShiftLeft instHShiftLeftUScalarIScalarRustM UScalar.shiftLeft_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftLeft, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 32 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem u64_ushr_i32 (word : Std.U64) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 64) :
    (word >>> shift) = ok (UScalar.mk (ty := .U64) (word.bv >>> shift.val.toNat)) := by
  unfold HShiftRight.hShiftRight instHShiftRightUScalarIScalarRustM UScalar.shiftRight_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftRight, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 64 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem u64_shl_i32 (word : Std.U64) (shift : Std.I32)
    (hLo : 0 ≤ shift.val) (hHi : shift.val < 64) :
    (word <<< shift) = ok (UScalar.mk (ty := .U64) (word.bv <<< shift.val.toNat)) := by
  unfold HShiftLeft.hShiftLeft instHShiftLeftUScalarIScalarRustM UScalar.shiftLeft_IScalar
  simp only [hLo, ↓reduceIte, UScalar.shiftLeft, UScalarTy.numBits]
  have hShiftLt : shift.val.toNat < 64 := by omega
  simp only [hShiftLt, ↓reduceIte]
  rfl

private theorem bv32_le_roundtrip (word : BitVec 32) :
    let b0 : BitVec 32 := BitVec.setWidth 32 (BitVec.setWidth 8 (word &&& 255#32))
    let b1 : BitVec 32 := BitVec.setWidth 32 (BitVec.setWidth 8 ((word >>> 8) &&& 255#32))
    let b2 : BitVec 32 := BitVec.setWidth 32 (BitVec.setWidth 8 ((word >>> 16) &&& 255#32))
    let b3 : BitVec 32 := BitVec.setWidth 32 (BitVec.setWidth 8 ((word >>> 24) &&& 255#32))
    (((b0 ||| (b1 <<< 8)) ||| (b2 <<< 16)) ||| (b3 <<< 24)) = word := by
  bv_decide

private theorem bv64_le_roundtrip (word : BitVec 64) :
    let b0 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 (word &&& 255#64))
    let b1 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 8) &&& 255#64))
    let b2 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 16) &&& 255#64))
    let b3 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 24) &&& 255#64))
    let b4 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 32) &&& 255#64))
    let b5 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 40) &&& 255#64))
    let b6 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 48) &&& 255#64))
    let b7 : BitVec 64 := BitVec.setWidth 64 (BitVec.setWidth 8 ((word >>> 56) &&& 255#64))
    (((((((b0 ||| (b1 <<< 8)) ||| (b2 <<< 16)) ||| (b3 <<< 24)) |||
      (b4 <<< 32)) ||| (b5 <<< 40)) ||| (b6 <<< 48)) ||| (b7 <<< 56)) = word := by
  bv_decide

private theorem array_make_index_usize {n : Std.Usize} {xs : List Std.U8}
    {hl : xs.length = n.val} {idx : Std.Usize} (hIn : idx.val < n.val) :
    Array.index_usize (Array.make n xs hl) idx =
      ok (xs.getD idx.val 0#u8) := by
  unfold Array.index_usize Array.make
  have hVal : (Array.from (n := n) xs hl).val = xs := Array.from_val _ _
  have hIn' : idx.val < xs.length := by omega
  have hGet : (Array.from (n := n) xs hl)[idx]? = some (xs.getD idx.val 0#u8) := by
    change (Array.from (n := n) xs hl).val[idx.val]? = _
    rw [hVal, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hIn']
    rfl
  rw [hGet]

private theorem usize_lit_val (k : Nat) (hk : k < 64) :
    (UScalar.ofNatCore (ty := .Usize) k (by
      rcases System.Platform.numBits_eq with hB | hB <;> simp [hB] <;> omega)).val = k :=
  rfl

private theorem iscalar_hcast_u32_bv (word : Std.I32) :
    (IScalar.hcast .U32 word).bv = word.bv := by
  change word.bv.signExtend 32 = word.bv
  simp

private theorem uscalar_hcast_i32_bv (word : Std.U32) :
    (UScalar.hcast .I32 word).bv = word.bv := by
  change BitVec.setWidth 32 word.bv = word.bv
  simp

/-- **ASKED Header Wire Roundtrip Theorem**: Hax-extracted
    `ipc_wire.decode_asked_header` is the exact left inverse of
    `ipc_wire.encode_asked_header` on every 21-byte `AskedHeader`. -/
theorem asked_header_roundtrip (header : AskedHeader) :
    (do
      let encoded ← encode_asked_header header
      decode_asked_header encoded) = ok header := by
  have h8 : (8#i32 : Std.I32).val = 8 := by decide
  have h16 : (16#i32 : Std.I32).val = 16 := by decide
  have h24 : (24#i32 : Std.I32).val = 24 := by decide
  have h32 : (32#i32 : Std.I32).val = 32 := by decide
  have h40 : (40#i32 : Std.I32).val = 40 := by decide
  have h48 : (48#i32 : Std.I32).val = 48 := by decide
  have h56 : (56#i32 : Std.I32).val = 56 := by decide
  have h21 : (21#usize : Std.Usize).val = 21 := usize_lit_val 21 (by omega)
  unfold encode_asked_header decode_asked_header
  simp only [lift, bind_ok,
    u64_ushr_i32 _ 8#i32 (by omega) (by omega),
    u64_ushr_i32 _ 16#i32 (by omega) (by omega),
    u64_ushr_i32 _ 24#i32 (by omega) (by omega),
    u64_ushr_i32 _ 32#i32 (by omega) (by omega),
    u64_ushr_i32 _ 40#i32 (by omega) (by omega),
    u64_ushr_i32 _ 48#i32 (by omega) (by omega),
    u64_ushr_i32 _ 56#i32 (by omega) (by omega),
    u32_ushr_i32 _ 8#i32 (by omega) (by omega),
    u32_ushr_i32 _ 16#i32 (by omega) (by omega),
    u32_ushr_i32 _ 24#i32 (by omega) (by omega)]
  simp only [
    array_make_index_usize (n := 21#usize) (idx := 0#usize) (by rw [h21, usize_lit_val 0 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 1#usize) (by rw [h21, usize_lit_val 1 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 2#usize) (by rw [h21, usize_lit_val 2 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 3#usize) (by rw [h21, usize_lit_val 3 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 4#usize) (by rw [h21, usize_lit_val 4 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 5#usize) (by rw [h21, usize_lit_val 5 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 6#usize) (by rw [h21, usize_lit_val 6 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 7#usize) (by rw [h21, usize_lit_val 7 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 8#usize) (by rw [h21, usize_lit_val 8 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 9#usize) (by rw [h21, usize_lit_val 9 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 10#usize) (by rw [h21, usize_lit_val 10 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 11#usize) (by rw [h21, usize_lit_val 11 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 12#usize) (by rw [h21, usize_lit_val 12 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 13#usize) (by rw [h21, usize_lit_val 13 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 14#usize) (by rw [h21, usize_lit_val 14 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 15#usize) (by rw [h21, usize_lit_val 15 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 16#usize) (by rw [h21, usize_lit_val 16 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 17#usize) (by rw [h21, usize_lit_val 17 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 18#usize) (by rw [h21, usize_lit_val 18 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 19#usize) (by rw [h21, usize_lit_val 19 (by omega)]; omega),
    array_make_index_usize (n := 21#usize) (idx := 20#usize) (by rw [h21, usize_lit_val 20 (by omega)]; omega),
    usize_lit_val 0 (by omega), usize_lit_val 1 (by omega), usize_lit_val 2 (by omega),
    usize_lit_val 3 (by omega), usize_lit_val 4 (by omega), usize_lit_val 5 (by omega),
    usize_lit_val 6 (by omega), usize_lit_val 7 (by omega), usize_lit_val 8 (by omega),
    usize_lit_val 9 (by omega), usize_lit_val 10 (by omega), usize_lit_val 11 (by omega),
    usize_lit_val 12 (by omega), usize_lit_val 13 (by omega), usize_lit_val 14 (by omega),
    usize_lit_val 15 (by omega), usize_lit_val 16 (by omega), usize_lit_val 17 (by omega),
    usize_lit_val 18 (by omega), usize_lit_val 19 (by omega), usize_lit_val 20 (by omega),
    List.getD_cons_zero, List.getD_cons_succ,
    bind_ok,
    u64_shl_i32 _ 8#i32 (by omega) (by omega),
    u64_shl_i32 _ 16#i32 (by omega) (by omega),
    u64_shl_i32 _ 24#i32 (by omega) (by omega),
    u64_shl_i32 _ 32#i32 (by omega) (by omega),
    u64_shl_i32 _ 40#i32 (by omega) (by omega),
    u64_shl_i32 _ 48#i32 (by omega) (by omega),
    u64_shl_i32 _ 56#i32 (by omega) (by omega),
    u32_shl_i32 _ 8#i32 (by omega) (by omega),
    u32_shl_i32 _ 16#i32 (by omega) (by omega),
    u32_shl_i32 _ 24#i32 (by omega) (by omega),
    h8, h16, h24, h32, h40, h48, h56]
  apply congrArg ok
  cases header with
  | mk tag id args vars fields_len =>
    simp only [AskedHeader.mk.injEq, true_and]
    refine ⟨uscalar_eq_of_bv_eq (bv64_le_roundtrip id.bv),
      uscalar_eq_of_bv_eq (bv32_le_roundtrip args.bv),
      uscalar_eq_of_bv_eq (bv32_le_roundtrip vars.bv),
      uscalar_eq_of_bv_eq (bv32_le_roundtrip fields_len.bv)⟩

/-- **TOLD Reply Frame Wire Roundtrip Theorem**: Hax-extracted
    `ipc_wire.decode_told` is the exact left inverse of `ipc_wire.encode_told`
    for every 33-byte `ToldFrame` (including signed `i32` exit/error codes). -/
theorem told_roundtrip (frame : ToldFrame) :
    (do
      let encoded ← encode_told frame
      decode_told encoded) = ok frame := by
  have h8 : (8#i32 : Std.I32).val = 8 := by decide
  have h16 : (16#i32 : Std.I32).val = 16 := by decide
  have h24 : (24#i32 : Std.I32).val = 24 := by decide
  have h32 : (32#i32 : Std.I32).val = 32 := by decide
  have h40 : (40#i32 : Std.I32).val = 40 := by decide
  have h48 : (48#i32 : Std.I32).val = 48 := by decide
  have h56 : (56#i32 : Std.I32).val = 56 := by decide
  have h33 : (33#usize : Std.Usize).val = 33 := usize_lit_val 33 (by omega)
  unfold encode_told decode_told
  simp only [lift, bind_ok,
    u64_ushr_i32 _ 8#i32 (by omega) (by omega),
    u64_ushr_i32 _ 16#i32 (by omega) (by omega),
    u64_ushr_i32 _ 24#i32 (by omega) (by omega),
    u64_ushr_i32 _ 32#i32 (by omega) (by omega),
    u64_ushr_i32 _ 40#i32 (by omega) (by omega),
    u64_ushr_i32 _ 48#i32 (by omega) (by omega),
    u64_ushr_i32 _ 56#i32 (by omega) (by omega),
    u32_ushr_i32 _ 8#i32 (by omega) (by omega),
    u32_ushr_i32 _ 16#i32 (by omega) (by omega),
    u32_ushr_i32 _ 24#i32 (by omega) (by omega)]
  simp only [
    array_make_index_usize (n := 33#usize) (idx := 0#usize) (by rw [h33, usize_lit_val 0 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 1#usize) (by rw [h33, usize_lit_val 1 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 2#usize) (by rw [h33, usize_lit_val 2 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 3#usize) (by rw [h33, usize_lit_val 3 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 4#usize) (by rw [h33, usize_lit_val 4 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 5#usize) (by rw [h33, usize_lit_val 5 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 6#usize) (by rw [h33, usize_lit_val 6 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 7#usize) (by rw [h33, usize_lit_val 7 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 8#usize) (by rw [h33, usize_lit_val 8 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 9#usize) (by rw [h33, usize_lit_val 9 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 10#usize) (by rw [h33, usize_lit_val 10 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 11#usize) (by rw [h33, usize_lit_val 11 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 12#usize) (by rw [h33, usize_lit_val 12 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 13#usize) (by rw [h33, usize_lit_val 13 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 14#usize) (by rw [h33, usize_lit_val 14 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 15#usize) (by rw [h33, usize_lit_val 15 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 16#usize) (by rw [h33, usize_lit_val 16 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 17#usize) (by rw [h33, usize_lit_val 17 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 18#usize) (by rw [h33, usize_lit_val 18 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 19#usize) (by rw [h33, usize_lit_val 19 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 20#usize) (by rw [h33, usize_lit_val 20 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 21#usize) (by rw [h33, usize_lit_val 21 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 22#usize) (by rw [h33, usize_lit_val 22 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 23#usize) (by rw [h33, usize_lit_val 23 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 24#usize) (by rw [h33, usize_lit_val 24 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 25#usize) (by rw [h33, usize_lit_val 25 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 26#usize) (by rw [h33, usize_lit_val 26 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 27#usize) (by rw [h33, usize_lit_val 27 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 28#usize) (by rw [h33, usize_lit_val 28 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 29#usize) (by rw [h33, usize_lit_val 29 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 30#usize) (by rw [h33, usize_lit_val 30 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 31#usize) (by rw [h33, usize_lit_val 31 (by omega)]; omega),
    array_make_index_usize (n := 33#usize) (idx := 32#usize) (by rw [h33, usize_lit_val 32 (by omega)]; omega),
    usize_lit_val 0 (by omega), usize_lit_val 1 (by omega), usize_lit_val 2 (by omega),
    usize_lit_val 3 (by omega), usize_lit_val 4 (by omega), usize_lit_val 5 (by omega),
    usize_lit_val 6 (by omega), usize_lit_val 7 (by omega), usize_lit_val 8 (by omega),
    usize_lit_val 9 (by omega), usize_lit_val 10 (by omega), usize_lit_val 11 (by omega),
    usize_lit_val 12 (by omega), usize_lit_val 13 (by omega), usize_lit_val 14 (by omega),
    usize_lit_val 15 (by omega), usize_lit_val 16 (by omega), usize_lit_val 17 (by omega),
    usize_lit_val 18 (by omega), usize_lit_val 19 (by omega), usize_lit_val 20 (by omega),
    usize_lit_val 21 (by omega), usize_lit_val 22 (by omega), usize_lit_val 23 (by omega),
    usize_lit_val 24 (by omega), usize_lit_val 25 (by omega), usize_lit_val 26 (by omega),
    usize_lit_val 27 (by omega), usize_lit_val 28 (by omega), usize_lit_val 29 (by omega),
    usize_lit_val 30 (by omega), usize_lit_val 31 (by omega), usize_lit_val 32 (by omega),
    List.getD_cons_zero, List.getD_cons_succ,
    bind_ok,
    u64_shl_i32 _ 8#i32 (by omega) (by omega),
    u64_shl_i32 _ 16#i32 (by omega) (by omega),
    u64_shl_i32 _ 24#i32 (by omega) (by omega),
    u64_shl_i32 _ 32#i32 (by omega) (by omega),
    u64_shl_i32 _ 40#i32 (by omega) (by omega),
    u64_shl_i32 _ 48#i32 (by omega) (by omega),
    u64_shl_i32 _ 56#i32 (by omega) (by omega),
    u32_shl_i32 _ 8#i32 (by omega) (by omega),
    u32_shl_i32 _ 16#i32 (by omega) (by omega),
    u32_shl_i32 _ 24#i32 (by omega) (by omega),
    h8, h16, h24, h32, h40, h48, h56]
  apply congrArg ok
  cases frame with
  | mk tag id pid code instructions cpu_ns =>
    simp only [ToldFrame.mk.injEq, true_and]
    refine ⟨uscalar_eq_of_bv_eq (bv64_le_roundtrip id.bv),
      uscalar_eq_of_bv_eq (bv32_le_roundtrip pid.bv),
      ?_,
      uscalar_eq_of_bv_eq (bv64_le_roundtrip instructions.bv),
      uscalar_eq_of_bv_eq (bv64_le_roundtrip cpu_ns.bv)⟩
    apply iscalar_eq_of_bv_eq
    rw [uscalar_hcast_i32_bv]
    exact (bv32_le_roundtrip (IScalar.hcast .U32 code).bv).trans (iscalar_hcast_u32_bv code)

/-- **ASKED Header & Descriptor-Mask Validation Theorem**: Hax-extracted
    `ipc_wire.validate_asked_header` returns `ok true` if and only if
    `header.tag` is `TAG_START` or `TAG_KILL` and `fdMask ≤ 7`. -/
theorem asked_header_valid_fd_mask (header : AskedHeader) (fdMask : Std.U8) :
    validate_asked_header header fdMask = ok true ↔ ValidAskedHeaderSpec header fdMask := by
  have h7 : MAX_FD_MASK.val = 7 := by
    unfold MAX_FD_MASK; decide
  unfold validate_asked_header is_valid_fd_mask ValidAskedHeaderSpec
  simp only [bind_ok, UScalar.le_equiv, h7]
  constructor
  · intro hOk
    have hTrue := ok_bool_inj hOk
    simp only [Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq] at hTrue
    exact hTrue
  · intro hSpec
    apply congrArg ok
    simp only [Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq]
    exact hSpec

/-- **Descriptor Count to Mask Bounds Theorem**: Every descriptor mask
    produced by Hax-extracted `ipc_wire.fd_mask_from_count` satisfies
    `mask ≤ 7`. -/
theorem fd_mask_from_count_valid (fdCount : Std.Usize) (mask : Std.U8)
    (hOk : fd_mask_from_count fdCount = ok (some mask)) :
    mask.val ≤ 7 := by
  unfold fd_mask_from_count at hOk
  match hVal : fdCount.val with
  | 0 =>
    rw [hVal] at hOk
    have hEq := congrArg Option.ofRustM hOk
    simp only [Option.ofRustM, RustM.match.ok, Option.some.injEq] at hEq
    subst hEq; decide
  | 1 =>
    rw [hVal] at hOk
    have hEq := congrArg Option.ofRustM hOk
    simp only [Option.ofRustM, RustM.match.ok, Option.some.injEq] at hEq
    subst hEq; decide
  | 2 =>
    rw [hVal] at hOk
    have hEq := congrArg Option.ofRustM hOk
    simp only [Option.ofRustM, RustM.match.ok, Option.some.injEq] at hEq
    subst hEq; decide
  | 3 =>
    rw [hVal] at hOk
    have hEq := congrArg Option.ofRustM hOk
    simp only [Option.ofRustM, RustM.match.ok, Option.some.injEq] at hEq
    subst hEq; decide
  | n + 4 =>
    rw [hVal] at hOk
    have hEq := congrArg Option.ofRustM hOk
    simp [Option.ofRustM, RustM.match.ok] at hEq

end BuriKernel.Verification.IpcWire
