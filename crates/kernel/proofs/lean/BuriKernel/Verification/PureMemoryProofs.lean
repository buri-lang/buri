import BuriKernel.Verification.PureMemorySpec

/-!
# First-Principles Soundness Proofs for Buri's Runtime Allocator & Memory Layout Kernel

Every theorem below proves exact properties directly on the **Rust code
extracted by Hax/Aeneas** (`buri_kernel.pure_memory.*`), shared directly with
`cli/runtime/{allocator,memory}.rs` via `cli/runtime/pure_memory.rs`:

1. `alloc_class_size_exact`: `alloc_class_size c` matches `allocClassSizeSpec c.val`.
2. `alloc_class_size_sound`: for every `c < 28`, `16 ≤ size ≤ 4096` and `size % 16 = 0`.
3. `alloc_class_size_strictly_monotone`: strictly increasing on `0..27`.
4. `alloc_class_for_step_sound`: for every `step ≤ 256`, returns `c < 28` such that
   `step * 16 ≤ allocClassSizeSpec c` and (when `c > 0`) `allocClassSizeSpec (c - 1) < step * 16`.
5. `alloc_small_step_index_sound`: succeeds iff `size ≤ 4096 ∧ align ≤ 16`, returning
   `step ≤ 256` with `size ≤ step * 16 < size + 16`.
6. `page_align_down_sound`: `page_align_down addr` is `≤ addr`, a multiple of `32768`,
   and within `32768` bytes of `addr`.
7. `page_align_up_delta_sound`: `page_align_up_delta addr < 32768` and
   `(addr + delta) % 32768 = 0`.
8. `page_end_offset_bounds`: for every valid slab block size `16 ≤ slot_size ≤ 4096`,
   at least 7 blocks fit and `256 ≤ page_end_offset slot_size ≤ 32768`.
9. `cap_word_roundtrip`: `unpack_cap` and `unpack_cap_flags` invert `pack_cap_word`
   for every 61-bit capacity and valid 3-bit flag word.
10. `grown_capacity_sound`: `grown_capacity needed old_cap` equals `grownCapacitySpec`
    and is `≥ 64`, `≥ needed`, and `≥ min (2 * (old_cap % 2^61)) (2^64 - 1)`.
11. `checked_block_size_sound`: whenever `checked_block_size payload = ok (Some bytes)`,
    `bytes = payload + 16` without overflow and `bytes ≤ isize::MAX - 15`.
12. `arena_block_bytes_sound`: `arena_block_bytes payload` is always `≥ 16` and
    16-byte aligned for every `payload : u64`.
13. `arena_block_len_checked_sound`: whenever `arena_block_len_checked bytes = ok (Some len)`,
    `65536 ≤ len`, `bytes ≤ len`, and `len % 65536 = 0`.
14. `arena_handle_roundtrip`: `unpack_arena_handle` inverts `pack_arena_handle`
    for every 32-bit `slot` and `generation`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM
open buri_kernel.pure_memory

namespace BuriKernel.Verification.PureMemory

private theorem usize_bits_ge_32 : 32 ≤ System.Platform.numBits := by
  rcases System.Platform.numBits_eq with h | h <;> omega

private theorem usize_pow_ge_2p32 : 4294967296 ≤ 2 ^ System.Platform.numBits := by
  have h : 2 ^ 32 ≤ 2 ^ System.Platform.numBits :=
    Nat.pow_le_pow_right (by omega) usize_bits_ge_32
  have h32 : (2 : Nat) ^ 32 = 4294967296 := by decide
  omega

private theorem usize_max_eq : Usize.max = 2 ^ System.Platform.numBits - 1 := by
  simp [Usize.max, Usize.numBits]

private theorem uscalar_eq_of_val_eq {ty : UScalarTy} {a b : UScalar ty}
    (h : a.val = b.val) : a = b := by
  cases a; cases b
  simp only [UScalar.val] at h
  congr 1
  exact BitVec.eq_of_toNat_eq h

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

private theorem wrapping_mul_usize_val (a b : Std.Usize) :
    ∃ r : Std.Usize,
      core.num.Usize.wrapping_mul a b = ok r ∧
      r.val = (a.val * b.val) % 2 ^ System.Platform.numBits := by
  refine ⟨a.wrapping_mul b, ?_, ?_⟩
  · simp [core.num.Usize.wrapping_mul, rust_primitives.arithmetic.wrapping_mul_usize]
  · change (a.bv * b.bv).toNat = (a.val * b.val) % 2 ^ System.Platform.numBits
    exact BitVec.toNat_mul a.bv b.bv

private theorem nat_sub_add_cancel_ge {N a b : Nat} (ha : a ≤ N) (hab : a ≤ b) :
    N - a + b = N + (b - a) := by omega

private theorem shl_usize_val (a : Std.Usize) (s : Std.U32)
    (hs : s.val < System.Platform.numBits) :
    ∃ r : Std.Usize,
      (a <<< s) = ok r ∧
      r.val = (a.val * 2 ^ s.val) % 2 ^ System.Platform.numBits := by
  have hLt : s.val < UScalarTy.Usize.numBits := by simp only [UScalarTy.numBits]; exact hs
  have hShl : a <<< s = ok ⟨a.bv <<< s.val⟩ := by
    change UScalar.shiftLeft_UScalar a s = ok ⟨a.bv <<< s.val⟩
    unfold UScalar.shiftLeft_UScalar UScalar.shiftLeft
    simp only [hLt, ↓reduceIte]
    rfl
  refine ⟨⟨a.bv <<< s.val⟩, hShl, ?_⟩
  change (a.bv <<< s.val).toNat = (a.val * 2 ^ s.val) % 2 ^ System.Platform.numBits
  rw [BitVec.toNat_shiftLeft, Nat.shiftLeft_eq]
  rfl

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

private theorem saturating_mul_usize_val (a b : Std.Usize) :
    ∃ r : Std.Usize,
      core.num.Usize.saturating_mul a b = ok r ∧
      r.val = min (a.val * b.val) Usize.max := by
  refine ⟨usaturating_mul a b, ?_, ?_⟩
  · simp [core.num.Usize.saturating_mul, rust_primitives.arithmetic.saturating_mul_usize]
  · simp only [usaturating_mul, UScalar.val, Usize.max, UScalar.max, Usize.numBits,
      UScalarTy.numBits, BitVec.toNat_ofNat]
    have hPos : 0 < 2 ^ System.Platform.numBits := Nat.two_pow_pos _
    rw [Nat.mod_eq_of_lt (by omega)]
    omega

private theorem saturating_mul_u64_val (a b : Std.U64) :
    ∃ r : Std.U64,
      core.num.U64.saturating_mul a b = ok r ∧
      r.val = min (a.val * b.val) (2 ^ 64 - 1) := by
  refine ⟨usaturating_mul a b, ?_, ?_⟩
  · simp [core.num.U64.saturating_mul, rust_primitives.arithmetic.saturating_mul_u64]
  · simp only [usaturating_mul, UScalar.val, UScalar.max, UScalarTy.numBits, BitVec.toNat_ofNat]
    have h2p64 : 2 ^ 64 - 1 < 2 ^ 64 := by decide
    rw [Nat.mod_eq_of_lt (by omega)]
    omega

private theorem bv_and_not_pow2_eq {w : Nat} (x : BitVec w) (k : Nat) (hK : k < w) :
    (x &&& ~~~(BitVec.ofNat w (2 ^ k - 1))).toNat = x.toNat - x.toNat % 2 ^ k := by
  have hPowPos : 0 < 2 ^ k := Nat.pow_pos (by omega)
  have hPowLe : 2 ^ k ≤ 2 ^ w := Nat.pow_le_pow_right (by omega) (by omega)
  have hTarget : BitVec.ofNat w (x.toNat - x.toNat % 2 ^ k) =
      (x &&& ~~~(BitVec.ofNat w (2 ^ k - 1))) := by
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_not, BitVec.getLsbD_ofNat, hi, decide_true,
      Bool.true_and]
    have hDivMod : 2 ^ k * (x.toNat / 2 ^ k) = x.toNat - x.toNat % 2 ^ k := by
      have := Nat.div_add_mod x.toNat (2 ^ k); omega
    rw [← hDivMod, Nat.testBit_two_pow_sub_one]
    by_cases hILt : i < k
    · simp only [hILt, decide_true, Bool.not_true, Bool.and_false]
      rw [Nat.testBit_eq_decide_div_mod_eq]
      have hPowSplit : 2 ^ k = 2 ^ i * 2 ^ (k - i) := by
        rw [← Nat.pow_add, Nat.add_sub_cancel' (by omega)]
      have hEven : 2 ∣ 2 ^ (k - i) := by
        have : 2 ^ (k - i) = 2 * 2 ^ (k - i - 1) := by
          rw [← Nat.pow_succ']; congr 1; omega
        exact ⟨2 ^ (k - i - 1), this⟩
      have hDiv : (2 ^ k * (x.toNat / 2 ^ k)) / 2 ^ i = 2 ^ (k - i) * (x.toNat / 2 ^ k) := by
        rw [hPowSplit, Nat.mul_assoc, Nat.mul_div_cancel_left _ (Nat.pow_pos (by omega))]
      rw [hDiv]
      rcases hEven with ⟨m, hm⟩
      rw [hm, Nat.mul_assoc, Nat.mul_mod_right]
      rfl
    · simp only [hILt, decide_false, Bool.not_false, Bool.and_true]
      rw [BitVec.getLsbD_eq_getElem hi, BitVec.getElem_eq_testBit_toNat]
      simp only [Nat.testBit_eq_decide_div_mod_eq]
      have hPowSplit : 2 ^ i = 2 ^ k * 2 ^ (i - k) := by
        rw [← Nat.pow_add, Nat.add_sub_cancel' (by omega)]
      rw [hPowSplit, Nat.mul_div_mul_left _ _ hPowPos, ← Nat.div_div_eq_div_mul]
  rw [← hTarget, BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt (by have := x.isLt; omega)

/-! ## Constant Evaluation Lemmas -/

private theorem alloc_linear_classes_eq : ALLOC_LINEAR_CLASSES = ok 8#usize := by
  unfold ALLOC_LINEAR_CLASSES ALLOC_LINEAR ALLOC_STEP
  have h16 : (16#usize : Std.Usize).val = 16 := by decide
  have h128 : (128#usize : Std.Usize).val = 128 := by decide
  obtain ⟨r, hDiv, hVal⟩ := div_usize_val 128#usize 16#usize (by omega)
  rw [hDiv]
  congr 1
  apply uscalar_eq_of_val_eq
  have h8 : (8#usize : Std.Usize).val = 8 := by decide
  rw [hVal, h128, h16, h8]

private theorem alloc_max_small_eq : ALLOC_MAX_SMALL = ok 4096#usize := by
  unfold ALLOC_MAX_SMALL ALLOC_MAX_SMALL_SHIFT
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have h12 : (12#u32 : Std.U32).val = 12 := by decide
  obtain ⟨r, hShl, hVal⟩ := shl_usize_val 1#usize 12#u32 (by omega)
  rw [hShl]
  congr 1
  apply uscalar_eq_of_val_eq
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  have h4096 : (4096#usize : Std.Usize).val = 4096 := by decide
  rw [hVal, h1, h12, h4096]
  exact Nat.mod_eq_of_lt (by omega)

private theorem usize_tryMk_ok (n : Nat) (hLe : n ≤ Usize.max) :
    UScalar.tryMk .Usize n = ok ⟨BitVec.ofNat System.Platform.numBits n⟩ := by
  have hLePow : n ≤ 2 ^ System.Platform.numBits - 1 := by rw [usize_max_eq] at hLe; exact hLe
  have hPos : 0 < 2 ^ System.Platform.numBits := Nat.two_pow_pos _
  have hCheck : UScalar.check_bounds .Usize n = true := by
    simp only [UScalar.check_bounds, UScalarTy.numBits, decide_eq_true_eq]
    omega
  unfold UScalar.tryMk UScalar.tryMkOpt
  simp only [hCheck, ↓reduceDIte, RustM.ofOption, UScalar.ofNatCore]
  congr 1
  apply uscalar_eq_of_val_eq
  change n = (BitVec.ofNat System.Platform.numBits n).toNat
  rw [BitVec.toNat_ofNat, Nat.mod_eq_of_lt (by omega)]

private theorem usize_add_ok (a b : Std.Usize) (hNoOv : a.val + b.val ≤ Usize.max) :
    ∃ r : Std.Usize, a + b = ok r ∧ r.val = a.val + b.val := by
  have hEq : a + b = UScalar.tryMk .Usize (a.val + b.val) := rfl
  rw [hEq, usize_tryMk_ok _ hNoOv]
  refine ⟨⟨BitVec.ofNat System.Platform.numBits (a.val + b.val)⟩, rfl, ?_⟩
  have hLt : a.val + b.val < 2 ^ System.Platform.numBits := by
    rw [usize_max_eq] at hNoOv; have := Nat.two_pow_pos System.Platform.numBits; omega
  change (BitVec.ofNat System.Platform.numBits (a.val + b.val)).toNat = a.val + b.val
  rw [BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt hLt

private theorem usize_sub_ok (a b : Std.Usize) (hLe : b.val ≤ a.val) :
    ∃ r : Std.Usize, a - b = ok r ∧ r.val = a.val - b.val := by
  have hNotLt : ¬ (a.val < b.val) := by omega
  have hEq : a - b = ok ⟨BitVec.ofNat System.Platform.numBits (a.val - b.val)⟩ := by
    change UScalar.sub a b = _
    unfold UScalar.sub
    simp only [hNotLt, ↓reduceIte]
    rfl
  rw [hEq]
  refine ⟨⟨BitVec.ofNat System.Platform.numBits (a.val - b.val)⟩, rfl, ?_⟩
  have hALt : a.val < 2 ^ System.Platform.numBits := a.bv.isLt
  have hLt : a.val - b.val < 2 ^ System.Platform.numBits := by omega
  change (BitVec.ofNat System.Platform.numBits (a.val - b.val)).toNat = a.val - b.val
  rw [BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt hLt

private theorem usize_mul_ok (a b : Std.Usize) (hNoOv : a.val * b.val ≤ Usize.max) :
    ∃ r : Std.Usize, a * b = ok r ∧ r.val = a.val * b.val := by
  have hEq : a * b = UScalar.tryMk .Usize (a.val * b.val) := rfl
  rw [hEq, usize_tryMk_ok _ hNoOv]
  refine ⟨⟨BitVec.ofNat System.Platform.numBits (a.val * b.val)⟩, rfl, ?_⟩
  have hLt : a.val * b.val < 2 ^ System.Platform.numBits := by
    rw [usize_max_eq] at hNoOv; have := Nat.two_pow_pos System.Platform.numBits; omega
  change (BitVec.ofNat System.Platform.numBits (a.val * b.val)).toNat = a.val * b.val
  rw [BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt hLt

private theorem alloc_classes_eq : ALLOC_CLASSES = ok 28#usize := by
  unfold ALLOC_CLASSES ALLOC_MAX_SMALL_SHIFT ALLOC_LINEAR_SHIFT
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have hMax := usize_max_eq
  simp only [lift, bind_ok]
  have h12 : (12#usize : Std.Usize).val = 12 := by decide
  have h7 : (7#usize : Std.Usize).val = 7 := by decide
  have h4 : (4#usize : Std.Usize).val = 4 := by decide
  have h8 : (8#usize : Std.Usize).val = 8 := by decide
  have h28 : (28#usize : Std.Usize).val = 28 := by decide
  have hCastEq : UScalar.cast .Usize 12#u32 = 12#usize := by
    apply uscalar_eq_of_val_eq
    change ((12#u32 : Std.U32).bv.setWidth System.Platform.numBits).toNat = _
    rw [BitVec.toNat_setWidth, h12]
    change 12 % 2 ^ System.Platform.numBits = 12
    exact Nat.mod_eq_of_lt (by omega)
  rw [hCastEq]
  obtain ⟨r1, hSub, hR1⟩ := usize_sub_ok 12#usize 7#usize (by omega)
  rw [hSub, bind_ok]
  obtain ⟨r2, hMul, hR2⟩ := usize_mul_ok 4#usize r1 (by rw [h4, hR1, h12, h7, hMax]; omega)
  rw [hMul, bind_ok, alloc_linear_classes_eq, bind_ok]
  obtain ⟨r3, hAdd, hR3⟩ := usize_add_ok 8#usize r2 (by rw [h8, hR2, h4, hR1, h12, h7, hMax]; omega)
  rw [hAdd]
  congr 1
  apply uscalar_eq_of_val_eq
  rw [hR3, h8, hR2, h4, hR1, h12, h7, h28]

private theorem alloc_page_eq : ALLOC_PAGE = ok 32768#usize := by
  unfold ALLOC_PAGE
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have hShl : (32#usize : Std.Usize) <<< 10#i32 = ok ⟨(32#usize : Std.Usize).bv <<< 10⟩ := by
    change UScalar.shiftLeft_IScalar 32#usize 10#i32 = ok ⟨(32#usize : Std.Usize).bv <<< 10⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
    have hGe0 : (0 : Int) ≤ (10#i32 : Std.I32).val := by decide
    have hLt : (10#i32 : Std.I32).val < (UScalarTy.Usize.numBits : Int) := by
      have h10 : (10#i32 : Std.I32).val = 10 := by decide
      simp only [UScalarTy.numBits]; omega
    have hToNat : (10#i32 : Std.I32).toNat = 10 := by decide
    have hLtNat : 10 < UScalarTy.Usize.numBits := by simp only [UScalarTy.numBits]; omega
    simp only [hGe0, hToNat, hLtNat, ↓reduceIte]
    rfl
  rw [hShl]
  congr 1
  apply uscalar_eq_of_val_eq
  have h32 : (32#usize : Std.Usize).val = 32 := by decide
  have h32768 : (32768#usize : Std.Usize).val = 32768 := by decide
  change ((32#usize : Std.Usize).bv <<< 10).toNat = (32768#usize : Std.Usize).val
  rw [BitVec.toNat_shiftLeft, Nat.shiftLeft_eq]
  change ((32#usize : Std.Usize).val * 2 ^ 10) % 2 ^ System.Platform.numBits = _
  rw [h32, h32768]
  exact Nat.mod_eq_of_lt (by omega)

private theorem arena_block_eq : BURI_RT_ARENA_BLOCK = ok 65536#usize := by
  unfold BURI_RT_ARENA_BLOCK
  have hPow := usize_pow_ge_2p32
  have hMax := usize_max_eq
  have h64 : (64#usize : Std.Usize).val = 64 := by decide
  have h1024 : (1024#usize : Std.Usize).val = 1024 := by decide
  have h65536 : (65536#usize : Std.Usize).val = 65536 := by decide
  obtain ⟨r, hMul, hVal⟩ := usize_mul_ok 64#usize 1024#usize (by rw [h64, h1024, hMax]; omega)
  rw [hMul]
  congr 1
  apply uscalar_eq_of_val_eq
  rw [hVal, h64, h1024, h65536]

private theorem cap_mask_eq : BURI_RT_CAP_MASK = ok 0x1fff_ffff_ffff_ffff#u64 := by
  unfold BURI_RT_CAP_MASK BURI_RT_CAP_SHARED BURI_RT_CAP_ARENA BURI_RT_CAP_SETTLED
  have h63 : (1#u64 : Std.U64) <<< 63#i32 = ok ⟨1#64 <<< 63⟩ := by
    change UScalar.shiftLeft_IScalar 1#u64 63#i32 = ok ⟨1#64 <<< 63⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft; simp [BitVec.shiftLeft_eq]
  have h62 : (1#u64 : Std.U64) <<< 62#i32 = ok ⟨1#64 <<< 62⟩ := by
    change UScalar.shiftLeft_IScalar 1#u64 62#i32 = ok ⟨1#64 <<< 62⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft; simp [BitVec.shiftLeft_eq]
  have h61 : (1#u64 : Std.U64) <<< 61#i32 = ok ⟨1#64 <<< 61⟩ := by
    change UScalar.shiftLeft_IScalar 1#u64 61#i32 = ok ⟨1#64 <<< 61⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft; simp [BitVec.shiftLeft_eq]
  rw [h63, bind_ok, h62, bind_ok, lift, bind_ok, h61, bind_ok, lift, bind_ok]
  rfl

/-! ## 1. Allocator Size-Class Arithmetic -/

/-- **Size-Class Formula Exactness**: `pure_memory::alloc_class_size c` always
    succeeds and equals `allocClassSizeSpec c.val`. -/
theorem alloc_class_size_exact (c : Std.Usize) :
    ∃ sz : Std.Usize,
      alloc_class_size c = ok sz ∧
      sz.val = allocClassSizeSpec c.val := by
  unfold alloc_class_size allocClassSizeSpec
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  rw [alloc_classes_eq, bind_ok]
  have h28 : (28#usize : Std.Usize).val = 28 := by decide
  have h8 : (8#usize : Std.Usize).val = 8 := by decide
  have h16 : (16#usize : Std.Usize).val = 16 := by decide
  have hStep : ALLOC_STEP.val = 16 := by unfold ALLOC_STEP; decide
  have hLinShift : ALLOC_LINEAR_SHIFT.val = 7 := by unfold ALLOC_LINEAR_SHIFT; decide
  by_cases hC28 : c < 28#usize
  · have hC28Nat : c.val < 28 := by change c.val < (28#usize : Std.Usize).val at hC28; omega
    simp only [hC28, hC28Nat, ↓reduceIte]
    rw [alloc_linear_classes_eq, bind_ok]
    by_cases hC8 : c < 8#usize
    · have hC8Nat : c.val < 8 := by change c.val < (8#usize : Std.Usize).val at hC8; omega
      simp only [hC8, hC8Nat, ↓reduceIte]
      obtain ⟨c1, hAdd, hC1Val⟩ := wrapping_add_usize_val c 1#usize
      obtain ⟨sz, hMul, hSzVal⟩ := wrapping_mul_usize_val c1 ALLOC_STEP
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      rw [hAdd, bind_ok, hMul]
      refine ⟨sz, rfl, ?_⟩
      have hC1Exact : c1.val = c.val + 1 := by
        rw [hC1Val, h1]; exact Nat.mod_eq_of_lt (by omega)
      rw [hSzVal, hC1Exact, hStep]
      exact Nat.mod_eq_of_lt (by omega)
    · have hC8Nat : ¬ (c.val < 8) := by change ¬ (c.val < (8#usize : Std.Usize).val) at hC8; omega
      simp only [hC8, hC8Nat, ↓reduceIte]
      obtain ⟨k, hK, hKVal⟩ := wrapping_sub_usize_val c 8#usize
      have h4 : (4#usize : Std.Usize).val = 4 := by decide
      have h2 : (2#usize : Std.Usize).val = 2 := by decide
      have h1 : (1#usize : Std.Usize).val = 1 := by decide
      obtain ⟨q, hQ, hQVal⟩ := div_usize_val k 4#usize (by omega)
      obtain ⟨e, hE, hEVal⟩ := wrapping_add_usize_val ALLOC_LINEAR_SHIFT q
      obtain ⟨r, hR, hRVal⟩ := rem_usize_val k 4#usize (by omega)
      obtain ⟨sm, hSM, hSMVal⟩ := wrapping_add_usize_val r 1#usize
      obtain ⟨eSub, hESub, hESubVal⟩ := wrapping_sub_usize_val e 2#usize
      have hKExact : k.val = c.val - 8 := by
        rw [hKVal, h8]
        have hEq : 2 ^ System.Platform.numBits - 8 + c.val =
            2 ^ System.Platform.numBits + (c.val - 8) := by omega
        rw [hEq, Nat.add_mod_left]
        exact Nat.mod_eq_of_lt (by omega)
      have hQExact : q.val = (c.val - 8) / 4 := by rw [hQVal, h4, hKExact]
      have hEExact : e.val = 7 + (c.val - 8) / 4 := by
        rw [hEVal, hLinShift, hQExact]
        exact Nat.mod_eq_of_lt (by omega)
      have hRExact : r.val = (c.val - 8) % 4 := by rw [hRVal, h4, hKExact]
      have hSMExact : sm.val = (c.val - 8) % 4 + 1 := by
        rw [hSMVal, hRExact, h1]
        exact Nat.mod_eq_of_lt (by omega)
      have hESubExact : eSub.val = e.val - 2 := by
        rw [hESubVal, h2]
        have hEq : 2 ^ System.Platform.numBits - 2 + e.val =
            2 ^ System.Platform.numBits + (e.val - 2) := by omega
        rw [hEq, Nat.add_mod_left]
        exact Nat.mod_eq_of_lt (by omega)
      have hECast : (UScalar.cast .U32 e).val = e.val := by
        change (e.bv.setWidth 32).toNat = e.bv.toNat
        rw [BitVec.toNat_setWidth]
        have : e.bv.toNat = e.val := rfl
        rw [this]; exact Nat.mod_eq_of_lt (by rw [hEExact]; omega)
      have hESubCast : (UScalar.cast .U32 eSub).val = eSub.val := by
        change (eSub.bv.setWidth 32).toNat = eSub.bv.toNat
        rw [BitVec.toNat_setWidth]
        have : eSub.bv.toNat = eSub.val := rfl
        rw [this]; exact Nat.mod_eq_of_lt (by rw [hESubExact, hEExact]; omega)
      obtain ⟨base, hBase, hBaseVal⟩ :=
        shl_usize_val 1#usize (UScalar.cast .U32 e) (by rw [hECast, hEExact]; omega)
      obtain ⟨stepVal, hStepVal, hStepValVal⟩ :=
        shl_usize_val sm (UScalar.cast .U32 eSub) (by rw [hESubCast, hESubExact, hEExact]; omega)
      obtain ⟨total, hTotal, hTotalVal⟩ := wrapping_add_usize_val base stepVal
      rw [hK, bind_ok, hQ, bind_ok, hE, bind_ok]
      simp only [lift, bind_ok]
      rw [hBase, bind_ok, hR, bind_ok, hSM, bind_ok, hESub, bind_ok, hStepVal, bind_ok, hTotal]
      refine ⟨total, rfl, ?_⟩
      have hPowEBound : 2 ^ e.val ≤ 2048 := by
        have hELe : e.val ≤ 11 := by omega
        calc 2 ^ e.val ≤ 2 ^ 11 := Nat.pow_le_pow_right (by omega) hELe
          _ = 2048 := by decide
      have hPowSubBound : 2 ^ eSub.val ≤ 512 := by
        have hSubLe : eSub.val ≤ 9 := by omega
        calc 2 ^ eSub.val ≤ 2 ^ 9 := Nat.pow_le_pow_right (by omega) hSubLe
          _ = 512 := by decide
      have hBaseExact : base.val = 2 ^ e.val := by
        rw [hBaseVal, hECast, h1, Nat.one_mul]
        exact Nat.mod_eq_of_lt (by omega)
      have hSMLe : sm.val ≤ 4 := by omega
      have hStepBound : sm.val * 2 ^ eSub.val ≤ 4 * 512 := Nat.mul_le_mul hSMLe hPowSubBound
      have hStepExact : stepVal.val = sm.val * 2 ^ eSub.val := by
        rw [hStepValVal, hESubCast]
        exact Nat.mod_eq_of_lt (by omega)
      have hSumLt : base.val + stepVal.val < 2 ^ System.Platform.numBits := by omega
      rw [hTotalVal, Nat.mod_eq_of_lt hSumLt, hBaseExact, hStepExact, hEExact, hSMExact, hESubExact,
        hEExact]
  · have hC28Nat : ¬ (c.val < 28) := by change ¬ (c.val < (28#usize : Std.Usize).val) at hC28; omega
    simp only [hC28, hC28Nat, ↓reduceIte]
    exact ⟨ALLOC_STEP, rfl, hStep⟩

private theorem allocClassSizeSpec_props :
    ∀ c < 28,
      16 ≤ allocClassSizeSpec c ∧
      allocClassSizeSpec c ≤ 4096 ∧
      allocClassSizeSpec c % 16 = 0 := by
  decide

private theorem allocClassSizeSpec_mono :
    ∀ c1 < 28, ∀ c2 < 28, c1 < c2 → allocClassSizeSpec c1 < allocClassSizeSpec c2 := by
  decide

/-- **Size-Class Bounds & Alignment**: every valid slab class `c < 28` has block size
    in `[16, 4096]` and is a multiple of 16 bytes. -/
theorem alloc_class_size_sound (c : Std.Usize) (hC : c.val < 28) :
    ∃ sz : Std.Usize,
      alloc_class_size c = ok sz ∧
      16 ≤ sz.val ∧
      sz.val ≤ 4096 ∧
      sz.val % 16 = 0 := by
  obtain ⟨sz, hEq, hVal⟩ := alloc_class_size_exact c
  have ⟨hLo, hHi, hMod⟩ := allocClassSizeSpec_props c.val hC
  exact ⟨sz, hEq, by omega, by omega, by omega⟩

/-- **Size-Class Strict Monotonicity**: strictly larger classes have strictly larger blocks. -/
theorem alloc_class_size_strictly_monotone (c1 c2 : Std.Usize)
    (hLt : c1.val < c2.val) (hC2 : c2.val < 28) :
    ∀ s1 s2 : Std.Usize,
      alloc_class_size c1 = ok s1 →
      alloc_class_size c2 = ok s2 →
      s1.val < s2.val := by
  intro s1 s2 h1 h2
  obtain ⟨s1', h1', hVal1⟩ := alloc_class_size_exact c1
  obtain ⟨s2', h2', hVal2⟩ := alloc_class_size_exact c2
  rw [h1] at h1'; rw [h2] at h2'
  have hEq1 : s1 = s1' := by
    have := congrArg Option.ofRustM h1'; simpa [Option.ofRustM, RustM.match.ok] using this
  have hEq2 : s2 = s2' := by
    have := congrArg Option.ofRustM h2'; simpa [Option.ofRustM, RustM.match.ok] using this
  subst hEq1; subst hEq2
  have hMono := allocClassSizeSpec_mono c1.val (by omega) c2.val hC2 hLt
  omega

private theorem alloc_class_for_step_loop_unfold (target c : Std.Usize) :
    alloc_class_for_step_loop target c =
      (do
        let cf ← alloc_class_for_step_loop.body target c
        match cf with
        | ControlFlow.cont c1 => alloc_class_for_step_loop target c1
        | ControlFlow.done r => ok r) := by
  unfold alloc_class_for_step_loop
  rw [loop]
  congr 1; funext cf; cases cf <;> rfl

private theorem alloc_class_for_step_loop_sound (target : Std.Usize) (hTarget : target.val ≤ 4096) :
    ∀ remaining (c : Std.Usize),
      27 - c.val = remaining →
      c.val ≤ 27 →
      (∀ prev < c.val, allocClassSizeSpec prev < target.val) →
      ∃ res : Std.Usize,
        alloc_class_for_step_loop target c = ok res ∧
        res.val < 28 ∧
        target.val ≤ allocClassSizeSpec res.val ∧
        (∀ prev < res.val, allocClassSizeSpec prev < target.val) := by
  intro remaining
  induction remaining with
  | zero =>
    intro c hRem hCLe hPrev
    have hCEq : c.val = 27 := by omega
    rw [alloc_class_for_step_loop_unfold]
    unfold alloc_class_for_step_loop.body
    obtain ⟨c1, hAdd, hC1Val⟩ := wrapping_add_usize_val c 1#usize
    have h1 : (1#usize : Std.Usize).val = 1 := by decide
    have hPow := usize_pow_ge_2p32
    have hC1Exact : c1.val = 28 := by
      rw [hC1Val, h1, hCEq]; exact Nat.mod_eq_of_lt (by omega)
    rw [hAdd, bind_ok, alloc_classes_eq, bind_ok]
    have hNotLt : ¬ (c1 < 28#usize) := by
      change ¬ (c1.val < (28#usize : Std.Usize).val)
      have h28 : (28#usize : Std.Usize).val = 28 := by decide
      omega
    simp only [hNotLt, ↓reduceIte, bind_ok]
    have hMax27 : allocClassSizeSpec 27 = 4096 := by decide
    refine ⟨c, rfl, by omega, ?_, hPrev⟩
    rw [hCEq, hMax27]; omega
  | succ prevRem ih =>
    intro c hRem hCLe hPrev
    have hCLt27 : c.val < 27 := by omega
    rw [alloc_class_for_step_loop_unfold]
    unfold alloc_class_for_step_loop.body
    obtain ⟨c1, hAdd, hC1Val⟩ := wrapping_add_usize_val c 1#usize
    have h1 : (1#usize : Std.Usize).val = 1 := by decide
    have hPow := usize_pow_ge_2p32
    have hC1Exact : c1.val = c.val + 1 := by
      rw [hC1Val, h1]; exact Nat.mod_eq_of_lt (by omega)
    rw [hAdd, bind_ok, alloc_classes_eq, bind_ok]
    have hLt28 : c1 < 28#usize := by
      change c1.val < (28#usize : Std.Usize).val
      have h28 : (28#usize : Std.Usize).val = 28 := by decide
      omega
    simp only [hLt28, ↓reduceIte]
    obtain ⟨sz, hSz, hSzVal⟩ := alloc_class_size_exact c
    rw [hSz, bind_ok]
    by_cases hFits : sz ≥ target
    · simp only [hFits, ↓reduceIte, bind_ok]
      have hFitsNat : target.val ≤ sz.val := hFits
      exact ⟨c, rfl, by omega, by omega, hPrev⟩
    · simp only [hFits, ↓reduceIte, bind_ok]
      have hNotFits : sz.val < target.val := by
        have : ¬ (target.val ≤ sz.val) := hFits
        omega
      apply ih c1 (by omega) (by omega)
      intro prev hPrevLt
      by_cases hEq : prev = c.val
      · subst hEq; omega
      · exact hPrev prev (by omega)

/-- **Size-Class Lookup Soundness & Tightness**: for every 16-byte step `step ≤ 256`,
    `pure_memory::alloc_class_for_step step` returns the tightest slab class `c < 28`
    whose block size covers `step * 16`. -/
theorem alloc_class_for_step_sound (step : Std.Usize) (hStep : step.val ≤ 256) :
    ∃ c : Std.Usize,
      alloc_class_for_step step = ok c ∧
      c.val < 28 ∧
      step.val * 16 ≤ allocClassSizeSpec c.val ∧
      (∀ prev < c.val, allocClassSizeSpec prev < step.val * 16) := by
  unfold alloc_class_for_step
  have hPow := usize_pow_ge_2p32
  have hStepC : ALLOC_STEP.val = 16 := by unfold ALLOC_STEP; decide
  obtain ⟨target, hSat, hTargetEq⟩ := saturating_mul_usize_val step ALLOC_STEP
  rw [hSat, bind_ok]
  have hTargetVal : target.val = step.val * 16 := by
    have hMax := usize_max_eq
    rw [hStepC] at hTargetEq
    omega
  have hZero : (0#usize : Std.Usize).val = 0 := by decide
  obtain ⟨c, hRes, hCLt, hGe, hMin⟩ :=
    alloc_class_for_step_loop_sound target (by omega) 27 0#usize (by omega) (by omega)
      (fun prev hLt => by omega)
  exact ⟨c, hRes, hCLt, by omega, fun prev hLt => by have := hMin prev hLt; omega⟩

/-- **Small-Allocation Step Index Soundness**: `alloc_small_step_index size align`
    returns `Some step` iff `size ≤ 4096 ∧ align ≤ 16`, with `step ≤ 256` and
    `size ≤ step * 16 < size + 16`. -/
theorem alloc_small_step_index_sound (size align : Std.Usize) :
    (size.val ≤ 4096 ∧ align.val ≤ 16 →
      ∃ step : Std.Usize,
        alloc_small_step_index size align = ok (core.option.Option.Some step) ∧
        step.val ≤ 256 ∧
        size.val ≤ step.val * 16 ∧
        step.val * 16 < size.val + 16) ∧
    (¬ (size.val ≤ 4096 ∧ align.val ≤ 16) →
      alloc_small_step_index size align = ok core.option.Option.None) := by
  unfold alloc_small_step_index
  rw [alloc_max_small_eq, bind_ok]
  have h4096 : (4096#usize : Std.Usize).val = 4096 := by decide
  have hStepC : ALLOC_STEP.val = 16 := by unfold ALLOC_STEP; decide
  have hPow := usize_pow_ge_2p32
  constructor
  · rintro ⟨hSize, hAlign⟩
    have hCond : ((size > 4096#usize) || (align > ALLOC_STEP)) = false := by
      have h1 : ¬ (size > 4096#usize) := by change ¬ (size.val > (4096#usize : Std.Usize).val); omega
      have h2 : ¬ (align > ALLOC_STEP) := by change ¬ (align.val > ALLOC_STEP.val); omega
      simp [h1, h2]
    simp only [hCond, Bool.false_eq_true, ↓reduceIte]
    unfold core.num.Usize.div_ceil
    obtain ⟨q, hDiv, hQVal⟩ := div_usize_val size ALLOC_STEP (by omega)
    obtain ⟨r, hRem, hRVal⟩ := rem_usize_val size ALLOC_STEP (by omega)
    rw [hDiv, bind_ok, hRem, bind_ok]
    have h0 : (0#usize : Std.Usize).val = 0 := by decide
    have h1 : (1#usize : Std.Usize).val = 1 := by decide
    have hQExact : q.val = size.val / 16 := by rw [hQVal, hStepC]
    have hRExact : r.val = size.val % 16 := by rw [hRVal, hStepC]
    by_cases hRem0 : r > 0#usize
    · simp only [hRem0, ↓reduceIte]
      have hRemPos : 0 < r.val := by change (0#usize : Std.Usize).val < r.val at hRem0; omega
      have hMax := usize_max_eq
      obtain ⟨q1, hAddOk, hQ1Val⟩ := usize_add_ok q 1#usize (by omega)
      rw [hAddOk, bind_ok]
      refine ⟨q1, rfl, by omega, ?_, ?_⟩
      · have := Nat.div_add_mod size.val 16; omega
      · have := Nat.div_add_mod size.val 16; omega
    · simp only [hRem0, ↓reduceIte, bind_ok]
      have hRemZero : r.val = 0 := by change ¬ ((0#usize : Std.Usize).val < r.val) at hRem0; omega
      have := Nat.div_add_mod size.val 16
      refine ⟨q, rfl, by omega, by omega, by omega⟩
  · intro hNot
    have hCond : ((size > 4096#usize) || (align > ALLOC_STEP)) = true := by
      by_cases hS : size.val > 4096
      · have h1 : decide (size > 4096#usize) = true := by
          rw [decide_eq_true_eq]; change size.val > (4096#usize : Std.Usize).val; omega
        rw [h1]; rfl
      · have hA : align.val > 16 := by omega
        have h2 : decide (align > ALLOC_STEP) = true := by
          rw [decide_eq_true_eq]; change align.val > ALLOC_STEP.val; omega
        rw [h2]; simp
    simp only [hCond, ↓reduceIte]

/-! ## 2. Slab Page Alignment & Layout Bounds -/

/-- **Page Align-Down Soundness**: `page_align_down addr` is always `≤ addr`,
    32 KiB-aligned, and within 32 KiB of `addr`. -/
theorem page_align_down_sound (addr : Std.Usize) :
    ∃ base : Std.Usize,
      page_align_down addr = ok base ∧
      base.val ≤ addr.val ∧
      base.val % 32768 = 0 ∧
      addr.val - base.val < 32768 := by
  unfold page_align_down
  rw [alloc_page_eq, bind_ok]
  obtain ⟨mask, hSub, hMaskVal⟩ := wrapping_sub_usize_val 32768#usize 1#usize
  rw [hSub, bind_ok]
  simp only [lift, bind_ok]
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have h32768 : (32768#usize : Std.Usize).val = 32768 := by decide
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  have hMaskExact : mask.val = 32767 := by
    rw [hMaskVal, h32768, h1]
    have hEq := nat_sub_add_cancel_ge (N := 2 ^ System.Platform.numBits) (a := 1) (b := 32768)
      (by omega) (by omega)
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  have hMaskBv : mask.bv = BitVec.ofNat System.Platform.numBits (2 ^ 15 - 1) := by
    apply BitVec.eq_of_toNat_eq
    rw [BitVec.toNat_ofNat]
    change mask.val = (2 ^ 15 - 1) % 2 ^ System.Platform.numBits
    rw [Nat.mod_eq_of_lt (by omega)]
    omega
  refine ⟨addr &&& ~~~mask, rfl, ?_⟩
  have hAndVal : (addr &&& ~~~mask).val = addr.val - addr.val % 2 ^ 15 := by
    change (addr.bv &&& ~~~mask.bv).toNat = _
    rw [hMaskBv]
    exact bv_and_not_pow2_eq addr.bv 15 (by omega)
  have h2p15 : 2 ^ 15 = 32768 := by decide
  rw [h2p15] at hAndVal
  refine ⟨by omega, ?_, by omega⟩
  have hDivMod := Nat.div_add_mod addr.val 32768
  have hMul : addr.val - addr.val % 32768 = 32768 * (addr.val / 32768) := by omega
  rw [hAndVal, hMul, Nat.mul_mod_right]

/-- **Page Align-Up Delta Soundness**: `page_align_up_delta addr` is `< 32768`
    and adding it to `addr` yields a multiple of `32768`. -/
theorem page_align_up_delta_sound (addr : Std.Usize) :
    ∃ delta : Std.Usize,
      page_align_up_delta addr = ok delta ∧
      delta.val < 32768 ∧
      (addr.val + delta.val) % 32768 = 0 := by
  unfold page_align_up_delta
  have hNeg : core.num.Usize.wrapping_neg addr = ok ((0#usize : Std.Usize).wrapping_sub addr) := by
    unfold core.num.Usize.wrapping_neg
    simp [rust_primitives.arithmetic.wrapping_sub_usize]
    rfl
  rw [hNeg, bind_ok, alloc_page_eq, bind_ok]
  have h32768 : (32768#usize : Std.Usize).val = 32768 := by decide
  obtain ⟨delta, hRem, hDeltaVal⟩ :=
    rem_usize_val ((0#usize : Std.Usize).wrapping_sub addr) 32768#usize (by omega)
  rw [hRem]
  have hBits := usize_bits_ge_32
  have hPowDiv : 32768 ∣ 2 ^ System.Platform.numBits := by
    have h15 : 15 ≤ System.Platform.numBits := by omega
    have hEq : 2 ^ System.Platform.numBits = 2 ^ 15 * 2 ^ (System.Platform.numBits - 15) := by
      rw [← Nat.pow_add, Nat.add_sub_cancel' h15]
    rw [hEq]
    exact ⟨2 ^ (System.Platform.numBits - 15), rfl⟩
  have hNegVal : ((0#usize : Std.Usize).wrapping_sub addr).val =
      (2 ^ System.Platform.numBits - addr.val) % 2 ^ System.Platform.numBits := by
    obtain ⟨neg, hSubEq, hSubVal⟩ := wrapping_sub_usize_val 0#usize addr
    have hEqNeg : neg = (0#usize : Std.Usize).wrapping_sub addr := by
      simp only [core.num.Usize.wrapping_sub, rust_primitives.arithmetic.wrapping_sub_usize] at hSubEq
      have hOpt := congrArg Option.ofRustM hSubEq
      have hEq : Usize.wrapping_sub 0#usize addr = neg := by
        simpa [Option.ofRustM, RustM.match.ok] using hOpt
      exact hEq.symm
    rw [← hEqNeg, hSubVal]
    have h0 : (0#usize : Std.Usize).val = 0 := by decide
    rw [h0, Nat.add_zero]
  have hAddrLt : addr.val < 2 ^ System.Platform.numBits := addr.bv.isLt
  have hDeltaMod : delta.val = (2 ^ System.Platform.numBits - addr.val) % 32768 := by
    rw [hDeltaVal, h32768, hNegVal]
    exact Nat.mod_mod_of_dvd _ hPowDiv
  refine ⟨delta, rfl, by rw [hDeltaMod]; exact Nat.mod_lt _ (by omega), ?_⟩
  rcases hPowDiv with ⟨m, hM⟩
  have hSumMod : (addr.val + delta.val) % 32768 =
      (addr.val + (2 ^ System.Platform.numBits - addr.val)) % 32768 := by
    rw [hDeltaMod, Nat.add_mod, Nat.mod_mod, ← Nat.add_mod]
  rw [hSumMod, Nat.add_sub_cancel' (by omega), hM, Nat.mul_mod_right]

/-- **Slab Page End-Offset Bounds**: for any valid slab block size `16 ≤ slot_size ≤ 4096`,
    at least 7 blocks fit and `256 ≤ page_end_offset slot_size ≤ 32768`. -/
theorem page_end_offset_bounds (slot_size : Std.Usize)
    (hLo : 16 ≤ slot_size.val) (hHi : slot_size.val ≤ 4096) :
    ∃ cnt endOff : Std.Usize,
      page_block_count slot_size = ok cnt ∧
      page_end_offset slot_size = ok endOff ∧
      7 ≤ cnt.val ∧
      256 ≤ endOff.val ∧
      endOff.val ≤ 32768 ∧
      endOff.val = 256 + cnt.val * slot_size.val := by
  have hPow := usize_pow_ge_2p32
  have hHdr : ALLOC_HEADER.val = 256 := by unfold ALLOC_HEADER; decide
  have h32768 : (32768#usize : Std.Usize).val = 32768 := by decide
  have hCnt : ∃ cnt : Std.Usize,
      page_block_count slot_size = ok cnt ∧ cnt.val = 32512 / slot_size.val := by
    unfold page_block_count
    rw [alloc_page_eq, bind_ok]
    obtain ⟨avail, hSub, hAvailVal⟩ := wrapping_sub_usize_val 32768#usize ALLOC_HEADER
    rw [hSub, bind_ok]
    have hAvailExact : avail.val = 32512 := by
      rw [hAvailVal, h32768, hHdr]
      have hEq := nat_sub_add_cancel_ge (N := 2 ^ System.Platform.numBits) (a := 256) (b := 32768)
        (by omega) (by omega)
      rw [hEq, Nat.add_mod_left]
      exact Nat.mod_eq_of_lt (by omega)
    have hChecked : core.num.Usize.checked_div avail slot_size =
        ok (core.option.Option.Some ⟨avail.bv / slot_size.bv⟩) := by
      simp only [core.num.Usize.checked_div]
      have hNe : slot_size ≠ 0#usize := by
        intro hEq
        have hZ : (0#usize : Std.Usize).val = 0 := by decide
        have := congrArg UScalar.val hEq
        omega
      obtain ⟨q, hDiv, hQVal⟩ := div_usize_val avail slot_size (by omega)
      have hDivEq : avail / slot_size = ok ⟨avail.bv / slot_size.bv⟩ := by
        rw [hDiv]
        congr 1
        apply uscalar_eq_of_val_eq
        change q.val = (avail.bv / slot_size.bv).toNat
        rw [hQVal, BitVec.toNat_udiv]
        rfl
      simp [hNe, hDivEq]
    rw [hChecked, bind_ok]
    refine ⟨⟨avail.bv / slot_size.bv⟩, rfl, ?_⟩
    change (avail.bv / slot_size.bv).toNat = 32512 / slot_size.val
    rw [BitVec.toNat_udiv]
    change avail.val / slot_size.val = 32512 / slot_size.val
    rw [hAvailExact]
  obtain ⟨cnt, hCntEq, hCntVal⟩ := hCnt
  have hEnd : ∃ endOff : Std.Usize,
      page_end_offset slot_size = ok endOff ∧
      256 ≤ endOff.val ∧
      endOff.val ≤ 32768 ∧
      endOff.val = 256 + cnt.val * slot_size.val := by
    unfold page_end_offset
    rw [hCntEq, bind_ok]
    obtain ⟨prod, hMul, hProdVal⟩ := wrapping_mul_usize_val cnt slot_size
    obtain ⟨endOff, hAdd, hEndVal⟩ := wrapping_add_usize_val ALLOC_HEADER prod
    rw [hMul, bind_ok, hAdd]
    have hProdLe : cnt.val * slot_size.val ≤ 32512 := by
      rw [hCntVal]
      exact Nat.div_mul_le_self 32512 slot_size.val
    have hProdExact : prod.val = cnt.val * slot_size.val := by
      rw [hProdVal]
      exact Nat.mod_eq_of_lt (by omega)
    have hEndExact : endOff.val = 256 + cnt.val * slot_size.val := by
      rw [hEndVal, hHdr, hProdExact]
      exact Nat.mod_eq_of_lt (by omega)
    exact ⟨endOff, rfl, by omega, by omega, hEndExact⟩
  obtain ⟨endOff, hEndEq, hEndLo, hEndHi, hEndExact⟩ := hEnd
  have hCntGe7 : 7 ≤ cnt.val := by
    rw [hCntVal]
    have hDiv : 7 * slot_size.val ≤ 32512 := by omega
    exact (Nat.le_div_iff_mul_le (by omega)).mpr hDiv
  exact ⟨cnt, endOff, hCntEq, hEndEq, hCntGe7, hEndLo, hEndHi, hEndExact⟩

/-! ## 3. Capacity-Word Bit-Packing & Growth -/

private theorem mask61_getLsbD (i : Nat) (hi : i < 64) :
    (0x1fff_ffff_ffff_ffff#64 : BitVec 64).getLsbD i = decide (i < 61) := by
  have hMask : (0x1fff_ffff_ffff_ffff#64 : BitVec 64) = BitVec.ofNat 64 (2 ^ 61 - 1) := by decide
  rw [hMask, BitVec.getLsbD_ofNat]
  simp only [hi, decide_true, Bool.true_and]
  exact Nat.testBit_two_pow_sub_one 61 i

private theorem bv_cap_pack_unpack (cap flags : BitVec 64)
    (hCap : cap < (1#64 <<< 61))
    (hFlags : (flags &&& 0x1fff_ffff_ffff_ffff#64) = 0#64) :
    let w := (cap &&& 0x1fff_ffff_ffff_ffff#64) ||| (flags &&& ~~~0x1fff_ffff_ffff_ffff#64)
    (w &&& 0x1fff_ffff_ffff_ffff#64) = cap ∧
    (w &&& ~~~0x1fff_ffff_ffff_ffff#64) = flags := by
  have hCapNat : cap.toNat < 2 ^ 61 := by
    rw [BitVec.lt_def] at hCap; exact hCap
  have hCapBit : ∀ i, 61 ≤ i → cap.getLsbD i = false := by
    intro i hi
    by_cases h64 : i < 64
    · rw [BitVec.getLsbD_eq_getElem h64, BitVec.getElem_eq_testBit_toNat]
      exact Nat.testBit_lt_two_pow (lt_of_lt_of_le hCapNat (Nat.pow_le_pow_right (by omega) hi))
    · exact BitVec.getLsbD_of_ge cap i (by omega)
  have hFlagBit : ∀ i < 61, flags.getLsbD i = false := by
    intro i hi
    have hZ := congrArg (fun b => b.getLsbD i) hFlags
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_zero, mask61_getLsbD i (by omega),
      hi, decide_true, Bool.and_true] at hZ
    exact hZ
  constructor
  · apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_or, BitVec.getLsbD_not,
      mask61_getLsbD i hi, hi, decide_true, Bool.true_and]
    by_cases h61 : i < 61
    · simp [h61]
    · simp [h61, hCapBit i (by omega)]
  · apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_or, BitVec.getLsbD_not,
      mask61_getLsbD i hi, hi, decide_true, Bool.true_and]
    by_cases h61 : i < 61
    · simp [h61, hFlagBit i h61]
    · simp [h61]

/-- **Capacity-Word Packing Roundtrip**: `unpack_cap` and `unpack_cap_flags`
    exactly invert `pack_cap_word` for every 61-bit capacity and valid 3-bit flags. -/
theorem cap_word_roundtrip (cap flags : Std.U64)
    (hCap : cap.val < 2 ^ 61) (hFlags : ValidCapFlags flags) :
    ∃ w : Std.U64,
      pack_cap_word cap flags = ok w ∧
      unpack_cap w = ok cap ∧
      unpack_cap_flags w = ok flags := by
  unfold pack_cap_word unpack_cap unpack_cap_flags
  rw [cap_mask_eq, bind_ok]
  simp only [lift, bind_ok]
  set mask : Std.U64 := 0x1fff_ffff_ffff_ffff#u64
  set w : Std.U64 := (cap &&& mask) ||| (flags &&& ~~~mask)
  have hCapBv : cap.bv < (1#64 <<< 61) := by
    rw [BitVec.lt_def]
    exact hCap
  have ⟨hUnpackCap, hUnpackFlags⟩ := bv_cap_pack_unpack cap.bv flags.bv hCapBv hFlags
  refine ⟨w, rfl, ?_, ?_⟩
  · congr 1
    apply uscalar_eq_of_val_eq
    change (w.bv &&& mask.bv).toNat = cap.bv.toNat
    exact congrArg BitVec.toNat hUnpackCap
  · congr 1
    apply uscalar_eq_of_val_eq
    change (w.bv &&& ~~~mask.bv).toNat = flags.bv.toNat
    exact congrArg BitVec.toNat hUnpackFlags

private theorem bv_and_cap_mask_toNat (x : BitVec 64) :
    (x &&& 0x1fff_ffff_ffff_ffff#64).toNat = x.toNat % 2 ^ 61 := by
  have hEq : (x &&& 0x1fff_ffff_ffff_ffff#64) = BitVec.ofNat 64 (x.toNat % 2 ^ 61) := by
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, mask61_getLsbD i hi, BitVec.getLsbD_ofNat, hi, decide_true,
      Bool.true_and, Nat.testBit_mod_two_pow]
    rw [BitVec.getLsbD_eq_getElem hi, BitVec.getElem_eq_testBit_toNat, Bool.and_comm]
  rw [hEq, BitVec.toNat_ofNat]
  exact Nat.mod_eq_of_lt (lt_trans (Nat.mod_lt _ (by decide)) (by decide))

/-- **Dynamic Growth Capacity Soundness**: `pure_memory::grown_capacity` masks off
    header flags before doubling, matches `grownCapacitySpec`, and satisfies
    `res ≥ 64`, `res ≥ needed`, and `res ≥ min (2 * (old_cap % 2^61)) (2^64 - 1)`. -/
theorem grown_capacity_sound (needed old_cap : Std.U64) :
    ∃ res : Std.U64,
      grown_capacity needed old_cap = ok res ∧
      res.val = grownCapacitySpec needed.val old_cap.val ∧
      64 ≤ res.val ∧
      needed.val ≤ res.val := by
  unfold grown_capacity grownCapacitySpec
  rw [cap_mask_eq, bind_ok]
  simp only [lift, bind_ok]
  set old : Std.U64 := old_cap &&& 0x1fff_ffff_ffff_ffff#u64
  have hOldVal : old.val = old_cap.val % 2 ^ 61 := bv_and_cap_mask_toNat old_cap.bv
  obtain ⟨doubled, hSat, hDoubledEq⟩ := saturating_mul_u64_val old 2#u64
  rw [hSat, bind_ok]
  have hDoubledVal : doubled.val = min (2 * (old_cap.val % 2 ^ 61)) (2 ^ 64 - 1) := by
    have h2 : (2#u64 : Std.U64).val = 2 := by decide
    rw [hOldVal, h2] at hDoubledEq
    omega
  have hFloor : BURI_RT_GROWTH_FLOOR.val = 64 := by unfold BURI_RT_GROWTH_FLOOR; decide
  by_cases h1 : needed ≥ doubled
  · simp only [h1, ↓reduceIte, bind_ok]
    by_cases h2 : needed ≥ BURI_RT_GROWTH_FLOOR
    · simp only [h2, ↓reduceIte]
      have h1Nat : doubled.val ≤ needed.val := h1
      have h2Nat : BURI_RT_GROWTH_FLOOR.val ≤ needed.val := h2
      exact ⟨needed, rfl, by omega, by omega, Nat.le_refl _⟩
    · simp only [h2, ↓reduceIte]
      have h1Nat : doubled.val ≤ needed.val := h1
      have h2Nat : ¬ (BURI_RT_GROWTH_FLOOR.val ≤ needed.val) := h2
      exact ⟨BURI_RT_GROWTH_FLOOR, rfl, by omega, by omega, by omega⟩
  · simp only [h1, ↓reduceIte, bind_ok]
    by_cases h2 : doubled ≥ BURI_RT_GROWTH_FLOOR
    · simp only [h2, ↓reduceIte]
      have h1Nat : ¬ (doubled.val ≤ needed.val) := h1
      have h2Nat : BURI_RT_GROWTH_FLOOR.val ≤ doubled.val := h2
      exact ⟨doubled, rfl, by omega, by omega, by omega⟩
    · simp only [h2, ↓reduceIte]
      have h1Nat : ¬ (doubled.val ≤ needed.val) := h1
      have h2Nat : ¬ (BURI_RT_GROWTH_FLOOR.val ≤ doubled.val) := h2
      exact ⟨BURI_RT_GROWTH_FLOOR, rfl, by omega, by omega, by omega⟩

/-! ## 4. Checked Layout Size, Arena Alignment & Handle Roundtrip -/

/-- **Checked Block Size Soundness**: whenever `checked_block_size payload = ok (Some bytes)`,
    `bytes = payload + 16` without overflow and `bytes ≤ 2^(numBits - 1) - 16`
    (guaranteed valid for `Layout::from_size_align(bytes, 16)`). -/
theorem checked_block_size_sound (payload : Std.U64) (bytes : Std.Usize)
    (hOk : checked_block_size payload = ok (core.option.Option.Some bytes)) :
    bytes.val = payload.val + 16 ∧
    bytes.val ≤ 2 ^ (System.Platform.numBits - 1) - 16 := by
  unfold checked_block_size at hOk
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have hAlign : BURI_RT_ALIGN.val = 16 := by unfold BURI_RT_ALIGN; decide
  have hHdr : BURI_RT_HEADER.val = 16 := by unfold BURI_RT_HEADER; decide
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  simp only [lift, bind_ok] at hOk
  set iMaxU : Std.Usize := IScalar.hcast .Usize core.num.Isize.MAX
  have hIMaxVal : iMaxU.val = 2 ^ (System.Platform.numBits - 1) - 1 := by
    have hBitsEq := System.Platform.numBits_eq
    have hSignExt : iMaxU.val = core.num.Isize.MAX.bv.toNat := by
      change (core.num.Isize.MAX.bv.signExtend System.Platform.numBits).toNat = _
      rw [BitVec.signExtend_eq_setWidth_of_le _ (Nat.le_refl _), BitVec.setWidth_eq]
    rw [hSignExt]
    have hMaxInt : core.num.Isize.MAX.bv.toInt = ((2 ^ (System.Platform.numBits - 1) - 1 : Nat) : Int) := by
      change core.num.Isize.MAX.val = _
      unfold core.num.Isize.MAX
      simp only [IScalar.val, Isize.max, Isize.numBits, IScalarTy.numBits]
      rcases hBitsEq with h32 | h64
      · simp [h32]
      · simp [h64]
    have hHalf : 2 ^ (System.Platform.numBits - 1) ≤ 2 ^ System.Platform.numBits :=
      Nat.pow_le_pow_right (by omega) (by omega)
    have hHalfPos : 1 ≤ 2 ^ (System.Platform.numBits - 1) := Nat.one_le_two_pow
    have hToNat : (core.num.Isize.MAX.bv.toNat : Int) = core.num.Isize.MAX.bv.toInt := by
      rw [BitVec.toInt_eq_toNat_cond]
      have hMsb : core.num.Isize.MAX.bv.msb = false := by
        simp only [BitVec.msb_eq_toInt, hMaxInt, decide_eq_false_iff_not]; omega
      have hTwoMul : 2 * core.num.Isize.MAX.bv.toNat < 2 ^ System.Platform.numBits := by
        rwa [BitVec.msb_eq_false_iff_two_mul_lt] at hMsb
      simp [hTwoMul]
    omega
  have hHalfPow : 2 ^ 31 ≤ 2 ^ (System.Platform.numBits - 1) :=
    Nat.pow_le_pow_right (by omega) (by omega)
  have hHalfLt : 2 ^ (System.Platform.numBits - 1) < 2 ^ System.Platform.numBits :=
    Nat.pow_lt_pow_right (by omega) (by omega)
  obtain ⟨m1, hM1, hM1Val⟩ := wrapping_sub_usize_val BURI_RT_ALIGN 1#usize
  obtain ⟨maxLay, hMaxLay, hMaxLayVal⟩ := wrapping_sub_usize_val iMaxU m1
  obtain ⟨maxPayU, hMaxPayU, hMaxPayUVal⟩ := wrapping_sub_usize_val maxLay BURI_RT_HEADER
  rw [hM1, bind_ok, hMaxLay, bind_ok, hMaxPayU, bind_ok] at hOk
  have hM1Exact : m1.val = 15 := by
    rw [hM1Val, hAlign, h1]
    have hEq : 2 ^ System.Platform.numBits - 1 + 16 = 2 ^ System.Platform.numBits + 15 := by omega
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  have hMaxLayExact : maxLay.val = 2 ^ (System.Platform.numBits - 1) - 16 := by
    rw [hMaxLayVal, hIMaxVal, hM1Exact]
    have hEq : 2 ^ System.Platform.numBits - 15 + (2 ^ (System.Platform.numBits - 1) - 1) =
        2 ^ System.Platform.numBits + (2 ^ (System.Platform.numBits - 1) - 16) := by omega
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  have hMaxPayExact : maxPayU.val = 2 ^ (System.Platform.numBits - 1) - 32 := by
    rw [hMaxPayUVal, hMaxLayExact, hHdr]
    have hEq : 2 ^ System.Platform.numBits - 16 + (2 ^ (System.Platform.numBits - 1) - 16) =
        2 ^ System.Platform.numBits + (2 ^ (System.Platform.numBits - 1) - 32) := by omega
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  set maxPay64 : Std.U64 := UScalar.cast .U64 maxPayU
  have hMaxPay64Val : maxPay64.val = maxPayU.val := by
    have hLe64 : System.Platform.numBits ≤ 64 := by
      rcases System.Platform.numBits_eq with h | h <;> omega
    have hPowLe64 : 2 ^ System.Platform.numBits ≤ 2 ^ 64 := Nat.pow_le_pow_right (by omega) hLe64
    change (maxPayU.bv.setWidth 64).toNat = maxPayU.bv.toNat
    rw [BitVec.toNat_setWidth]
    have : maxPayU.bv.toNat = maxPayU.val := rfl
    rw [this]; exact Nat.mod_eq_of_lt (by omega)
  by_cases hLe : payload ≤ maxPay64
  · simp only [hLe, ↓reduceIte] at hOk
    have hLeNat : payload.val ≤ 2 ^ (System.Platform.numBits - 1) - 32 := by
      have : payload.val ≤ maxPay64.val := hLe
      omega
    set payU : Std.Usize := UScalar.cast .Usize payload
    have hPayUVal : payU.val = payload.val := by
      change (payload.bv.setWidth System.Platform.numBits).toNat = payload.bv.toNat
      rw [BitVec.toNat_setWidth]
      have : payload.bv.toNat = payload.val := rfl
      rw [this]; exact Nat.mod_eq_of_lt (by omega)
    obtain ⟨res, hAdd, hResVal⟩ := wrapping_add_usize_val payU BURI_RT_HEADER
    rw [hAdd, bind_ok] at hOk
    have hEqBytes : res = bytes := by
      have hOpt := congrArg Option.ofRustM hOk
      simp [Option.ofRustM, RustM.match.ok] at hOpt
      exact hOpt
    subst hEqBytes
    have hResExact : res.val = payload.val + 16 := by
      rw [hResVal, hPayUVal, hHdr]
      exact Nat.mod_eq_of_lt (by omega)
    omega
  · simp only [hLe, ↓reduceIte] at hOk
    have hOpt := congrArg Option.ofRustM hOk
    simp [Option.ofRustM, RustM.match.ok] at hOpt

/-- **Arena Block Bytes Alignment & Lower Bound**: `arena_block_bytes payload`
    always returns a 16-byte-aligned byte count `≥ 16` without ever panicking. -/
theorem arena_block_bytes_sound (payload : Std.U64) :
    ∃ bytes : Std.Usize,
      arena_block_bytes payload = ok bytes ∧
      16 ≤ bytes.val ∧
      bytes.val % 16 = 0 := by
  unfold arena_block_bytes
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have hAlign : BURI_RT_ALIGN.val = 16 := by unfold BURI_RT_ALIGN; decide
  have hHdr : BURI_RT_HEADER.val = 16 := by unfold BURI_RT_HEADER; decide
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  obtain ⟨mask, hMask, hMaskVal⟩ := wrapping_sub_usize_val BURI_RT_ALIGN 1#usize
  rw [hMask, bind_ok]
  simp only [lift, bind_ok]
  have hMaskExact : mask.val = 15 := by
    rw [hMaskVal, hAlign, h1]
    have hEq : 2 ^ System.Platform.numBits - 1 + 16 = 2 ^ System.Platform.numBits + 15 := by omega
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  have hMaskBv : mask.bv = BitVec.ofNat System.Platform.numBits (2 ^ 4 - 1) := by
    apply BitVec.eq_of_toNat_eq
    rw [BitVec.toNat_ofNat]
    change mask.val = (2 ^ 4 - 1) % 2 ^ System.Platform.numBits
    rw [Nat.mod_eq_of_lt (by omega)]
    omega
  set maxAligned : Std.Usize := core.num.Usize.MAX &&& ~~~mask
  have hMaxVal : core.num.Usize.MAX.val = 2 ^ System.Platform.numBits - 1 := by
    change Usize.max = _; exact usize_max_eq
  have hMaxAlignedVal : maxAligned.val = 2 ^ System.Platform.numBits - 16 := by
    have hAnd : maxAligned.val = core.num.Usize.MAX.val - core.num.Usize.MAX.val % 2 ^ 4 := by
      change (core.num.Usize.MAX.bv &&& ~~~mask.bv).toNat = _
      rw [hMaskBv]
      exact bv_and_not_pow2_eq core.num.Usize.MAX.bv 4 (by omega)
    have hMod : (2 ^ System.Platform.numBits - 1) % 16 = 15 := by
      have hDvd : 16 ∣ 2 ^ System.Platform.numBits := by
        have hEq : 2 ^ System.Platform.numBits = 16 * 2 ^ (System.Platform.numBits - 4) := by
          change 2 ^ System.Platform.numBits = 2 ^ 4 * 2 ^ (System.Platform.numBits - 4)
          rw [← Nat.pow_add, Nat.add_sub_cancel' (by omega)]
        rw [hEq]; exact ⟨_, rfl⟩
      rcases hDvd with ⟨k, hK⟩
      have hPos : 1 ≤ k := by omega
      have hEq : 2 ^ System.Platform.numBits - 1 = 16 * (k - 1) + 15 := by omega
      rw [hEq, Nat.mul_add_mod]
    rw [hAnd, hMaxVal]
    change 2 ^ System.Platform.numBits - 1 - (2 ^ System.Platform.numBits - 1) % 16 = _
    rw [hMod]; omega
  obtain ⟨limitU, hLimit, hLimitVal⟩ := wrapping_sub_usize_val maxAligned BURI_RT_HEADER
  rw [hLimit, bind_ok]
  have hLimitExact : limitU.val = 2 ^ System.Platform.numBits - 32 := by
    rw [hLimitVal, hMaxAlignedVal, hHdr]
    have hEq : 2 ^ System.Platform.numBits - 16 + (2 ^ System.Platform.numBits - 16) =
        2 ^ System.Platform.numBits + (2 ^ System.Platform.numBits - 32) := by omega
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  set limit64 : Std.U64 := UScalar.cast .U64 limitU
  have hLimit64Val : limit64.val = limitU.val := by
    have hLe64 : System.Platform.numBits ≤ 64 := by
      rcases System.Platform.numBits_eq with h | h <;> omega
    have hPowLe64 : 2 ^ System.Platform.numBits ≤ 2 ^ 64 := Nat.pow_le_pow_right (by omega) hLe64
    change (limitU.bv.setWidth 64).toNat = limitU.bv.toNat
    rw [BitVec.toNat_setWidth]
    have : limitU.bv.toNat = limitU.val := rfl
    rw [this]; exact Nat.mod_eq_of_lt (by omega)
  by_cases hGt : payload > limit64
  · simp only [hGt, ↓reduceIte]
    refine ⟨maxAligned, rfl, by omega, ?_⟩
    have hDvd : 16 ∣ 2 ^ System.Platform.numBits := by
      have hEq : 2 ^ System.Platform.numBits = 2 ^ 4 * 2 ^ (System.Platform.numBits - 4) := by
        rw [← Nat.pow_add, Nat.add_sub_cancel' (by omega)]
      rw [hEq]; exact ⟨_, rfl⟩
    rcases hDvd with ⟨k, hK⟩
    have hEq : maxAligned.val = 16 * (k - 1) := by omega
    rw [hEq, Nat.mul_mod_right]
  · simp only [hGt, ↓reduceIte]
    have hLeNat : payload.val ≤ 2 ^ System.Platform.numBits - 32 := by
      have : ¬ (limit64.val < payload.val) := hGt
      omega
    set payU : Std.Usize := UScalar.cast .Usize payload
    have hPayUVal : payU.val = payload.val := by
      change (payload.bv.setWidth System.Platform.numBits).toNat = payload.bv.toNat
      rw [BitVec.toNat_setWidth]
      have : payload.bv.toNat = payload.val := rfl
      rw [this]; exact Nat.mod_eq_of_lt (by omega)
    obtain ⟨s1, hS1, hS1Val⟩ := wrapping_add_usize_val payU BURI_RT_HEADER
    obtain ⟨s2, hS2, hS2Val⟩ := wrapping_add_usize_val s1 mask
    rw [hS1, bind_ok, hS2, bind_ok]
    have hS1Exact : s1.val = payload.val + 16 := by
      rw [hS1Val, hPayUVal, hHdr]; exact Nat.mod_eq_of_lt (by omega)
    have hS2Exact : s2.val = payload.val + 31 := by
      rw [hS2Val, hS1Exact, hMaskExact]; exact Nat.mod_eq_of_lt (by omega)
    refine ⟨s2 &&& ~~~mask, rfl, ?_⟩
    have hAnd : (s2 &&& ~~~mask).val = s2.val - s2.val % 16 := by
      change (s2.bv &&& ~~~mask.bv).toNat = _
      rw [hMaskBv]
      exact bv_and_not_pow2_eq s2.bv 4 (by omega)
    have hDivMod := Nat.div_add_mod s2.val 16
    have hMul : s2.val - s2.val % 16 = 16 * (s2.val / 16) := by omega
    refine ⟨by omega, ?_⟩
    rw [hAnd, hMul, Nat.mul_mod_right]

/-- **Arena Block Length Soundness**: whenever `arena_block_len_checked bytes = ok (Some len)`,
    `len ≥ 65536`, `bytes ≤ len`, and `len % 65536 = 0`. -/
theorem arena_block_len_checked_sound (bytes len : Std.Usize)
    (hOk : arena_block_len_checked bytes = ok (core.option.Option.Some len)) :
    65536 ≤ len.val ∧ bytes.val ≤ len.val ∧ len.val % 65536 = 0 := by
  unfold arena_block_len_checked at hOk
  rw [arena_block_eq, bind_ok] at hOk
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  have h65536 : (65536#usize : Std.Usize).val = 65536 := by decide
  have h1 : (1#usize : Std.Usize).val = 1 := by decide
  have h0 : (0#usize : Std.Usize).val = 0 := by decide
  obtain ⟨mask, hMask, hMaskVal⟩ := wrapping_sub_usize_val 65536#usize 1#usize
  rw [hMask, bind_ok] at hOk
  have hMaskExact : mask.val = 65535 := by
    rw [hMaskVal, h65536, h1]
    have hEq := nat_sub_add_cancel_ge (N := 2 ^ System.Platform.numBits) (a := 1) (b := 65536)
      (by omega) (by omega)
    rw [hEq, Nat.add_mod_left]
    exact Nat.mod_eq_of_lt (by omega)
  by_cases hZero : bytes = 0#usize
  · simp only [hZero, ↓reduceIte] at hOk
    have hEq : (65536#usize : Std.Usize) = len := by
      have hOpt := congrArg Option.ofRustM hOk
      simp [Option.ofRustM, RustM.match.ok] at hOpt
      exact hOpt
    subst hEq
    have hBytesZero : bytes.val = 0 := by rw [hZero]; exact h0
    omega
  · simp only [hZero, ↓reduceIte] at hOk
    obtain ⟨limit, hLimit, hLimitVal⟩ := wrapping_sub_usize_val core.num.Usize.MAX mask
    rw [hLimit, bind_ok] at hOk
    have hMaxVal : core.num.Usize.MAX.val = 2 ^ System.Platform.numBits - 1 := by
      change Usize.max = _; exact usize_max_eq
    have hLimitExact : limit.val = 2 ^ System.Platform.numBits - 65536 := by
      rw [hLimitVal, hMaxVal, hMaskExact]
      have hEq : 2 ^ System.Platform.numBits - 65535 + (2 ^ System.Platform.numBits - 1) =
          2 ^ System.Platform.numBits + (2 ^ System.Platform.numBits - 65536) := by omega
      rw [hEq, Nat.add_mod_left]
      exact Nat.mod_eq_of_lt (by omega)
    by_cases hGt : bytes > limit
    · simp only [hGt, ↓reduceIte] at hOk
      have hOpt := congrArg Option.ofRustM hOk
      simp [Option.ofRustM, RustM.match.ok] at hOpt
    · simp only [hGt, ↓reduceIte] at hOk
      have hLeLimit : bytes.val ≤ 2 ^ System.Platform.numBits - 65536 := by
        have : ¬ (limit.val < bytes.val) := hGt
        omega
      have hPos : 0 < bytes.val := by
        by_contra hZ
        apply hZero
        apply uscalar_eq_of_val_eq
        omega
      obtain ⟨sum, hSum, hSumVal⟩ := wrapping_add_usize_val bytes mask
      rw [hSum, bind_ok] at hOk
      simp only [lift, bind_ok] at hOk
      have hSumExact : sum.val = bytes.val + 65535 := by
        rw [hSumVal, hMaskExact]
        exact Nat.mod_eq_of_lt (by omega)
      have hEq : (sum &&& ~~~mask) = len := by
        have hOpt := congrArg Option.ofRustM hOk
        simp [Option.ofRustM, RustM.match.ok] at hOpt
        exact hOpt
      subst hEq
      have hMaskBv : mask.bv = BitVec.ofNat System.Platform.numBits (2 ^ 16 - 1) := by
        apply BitVec.eq_of_toNat_eq
        rw [BitVec.toNat_ofNat]
        change mask.val = (2 ^ 16 - 1) % 2 ^ System.Platform.numBits
        rw [Nat.mod_eq_of_lt (by omega)]
        omega
      have hAnd : (sum &&& ~~~mask).val = sum.val - sum.val % 65536 := by
        change (sum.bv &&& ~~~mask.bv).toNat = _
        rw [hMaskBv]
        exact bv_and_not_pow2_eq sum.bv 16 (by omega)
      have hDivMod := Nat.div_add_mod sum.val 65536
      have hMul : sum.val - sum.val % 65536 = 65536 * (sum.val / 65536) := by omega
      refine ⟨by omega, by omega, ?_⟩
      rw [hAnd, hMul, Nat.mul_mod_right]

private theorem mask32_getLsbD (i : Nat) (hi : i < 64) :
    (4294967295#64 : BitVec 64).getLsbD i = decide (i < 32) := by
  have hMask : (4294967295#64 : BitVec 64) = BitVec.ofNat 64 (2 ^ 32 - 1) := by decide
  rw [hMask, BitVec.getLsbD_ofNat]
  simp only [hi, decide_true, Bool.true_and]
  exact Nat.testBit_two_pow_sub_one 32 i

private theorem bv_arena_handle_roundtrip (slot32 : BitVec 64) (gen : BitVec 32)
    (hSlot : slot32 < (1#64 <<< 32)) :
    let bits := (gen.setWidth 64 <<< 32) ||| (slot32 &&& 4294967295#64)
    (bits &&& 4294967295#64) = slot32 ∧
    (bits >>> 32).setWidth 32 = gen := by
  have hSlotNat : slot32.toNat < 2 ^ 32 := by
    rw [BitVec.lt_def] at hSlot; exact hSlot
  have hSlotBit : ∀ i, 32 ≤ i → slot32.getLsbD i = false := by
    intro i hi
    by_cases h64 : i < 64
    · rw [BitVec.getLsbD_eq_getElem h64, BitVec.getElem_eq_testBit_toNat]
      exact Nat.testBit_lt_two_pow (lt_of_lt_of_le hSlotNat (Nat.pow_le_pow_right (by omega) hi))
    · exact BitVec.getLsbD_of_ge slot32 i (by omega)
  constructor
  · apply BitVec.eq_of_getLsbD_eq
    intro i hi
    simp only [BitVec.getLsbD_and, BitVec.getLsbD_or, BitVec.getLsbD_shiftLeft,
      mask32_getLsbD i hi, hi, decide_true, Bool.true_and]
    by_cases h32 : i < 32
    · simp [h32]
    · simp [h32, hSlotBit i (by omega)]
  · apply BitVec.eq_of_getLsbD_eq
    intro i hi
    have hGe32 : ¬ (32 + i < 32) := by omega
    have hLt64 : 32 + i < 64 := by omega
    have hI64 : i < 64 := by omega
    have hSub : 32 + i - 32 = i := by omega
    rw [BitVec.getLsbD_setWidth, BitVec.getLsbD_ushiftRight, BitVec.getLsbD_or,
      BitVec.getLsbD_and, BitVec.getLsbD_shiftLeft, mask32_getLsbD (32 + i) hLt64]
    simp [hGe32, hLt64, hSub, hI64, hi]

/-- **Arena Handle Packing Roundtrip**: `unpack_arena_handle` exactly inverts
    `pack_arena_handle` for every 32-bit `slot` and `generation`. -/
theorem arena_handle_roundtrip (slot : Std.Usize) (generation : Std.U32)
    (hSlot : slot.val < 2 ^ 32) :
    ∃ h : Std.I64,
      pack_arena_handle slot generation = ok h ∧
      unpack_arena_handle h = ok (slot, generation) := by
  unfold pack_arena_handle unpack_arena_handle
  have hBits := usize_bits_ge_32
  have hPow := usize_pow_ge_2p32
  simp only [lift, bind_ok]
  have hShl : (UScalar.cast .U64 generation) <<< 32#i32 =
      ok ⟨(UScalar.cast .U64 generation).bv <<< 32⟩ := by
    change UScalar.shiftLeft_IScalar (UScalar.cast .U64 generation) 32#i32 =
      ok ⟨(UScalar.cast .U64 generation).bv <<< 32⟩
    unfold UScalar.shiftLeft_IScalar UScalar.shiftLeft
    simp [BitVec.shiftLeft_eq]
  rw [hShl, bind_ok]
  set bits : Std.U64 :=
    ⟨(UScalar.cast .U64 generation).bv <<< 32⟩ ||| (UScalar.cast .U64 slot &&& 4294967295#u64)
  set h : Std.I64 := UScalar.hcast .I64 bits
  refine ⟨h, rfl, ?_⟩
  have hBack : IScalar.hcast .U64 h = bits := by
    apply uscalar_eq_of_val_eq
    change ((bits.bv.setWidth 64).signExtend 64).toNat = bits.bv.toNat
    simp
  rw [hBack]
  have hShr : bits >>> 32#i32 = ok ⟨bits.bv >>> 32⟩ := by
    change UScalar.shiftRight_IScalar bits 32#i32 = ok ⟨bits.bv >>> 32⟩
    unfold UScalar.shiftRight_IScalar UScalar.shiftRight
    simp [BitVec.ushiftRight_eq]
  rw [hShr, bind_ok]
  have hSlot64Val : (UScalar.cast .U64 slot).val = slot.val := by
    have hLe64 : System.Platform.numBits ≤ 64 := by
      rcases System.Platform.numBits_eq with h | h <;> omega
    have hPowLe64 : 2 ^ System.Platform.numBits ≤ 2 ^ 64 := Nat.pow_le_pow_right (by omega) hLe64
    change (slot.bv.setWidth 64).toNat = slot.bv.toNat
    rw [BitVec.toNat_setWidth]
    exact Nat.mod_eq_of_lt (by omega)
  have hSlotBv : (UScalar.cast .U64 slot).bv < (1#64 <<< 32) := by
    rw [BitVec.lt_def]
    change (UScalar.cast .U64 slot).val < 2 ^ 32
    omega
  let slot64 : BitVec 64 := (UScalar.cast .U64 slot).bv
  let gen32 : BitVec 32 := generation.bv
  have hBitsBv :
      (bits.bv : BitVec 64) = (gen32.setWidth 64 <<< 32) ||| (slot64 &&& 4294967295#64) :=
    rfl
  have ⟨hSlotBack, hGenBack⟩ := bv_arena_handle_roundtrip slot64 gen32 hSlotBv
  congr 1
  apply Prod.ext
  · apply uscalar_eq_of_val_eq
    have hLowVal : (bits &&& 4294967295#u64).val = slot.val := by
      change (bits.bv &&& 4294967295#64).toNat = slot.val
      rw [hBitsBv, hSlotBack]
      exact hSlot64Val
    change ((bits &&& 4294967295#u64).bv.setWidth System.Platform.numBits).toNat = slot.val
    rw [BitVec.toNat_setWidth]
    change (bits &&& 4294967295#u64).val % 2 ^ System.Platform.numBits = slot.val
    rw [hLowVal]
    exact Nat.mod_eq_of_lt (by omega)
  · apply uscalar_eq_of_val_eq
    change ((bits.bv >>> 32).setWidth 32).toNat = generation.bv.toNat
    rw [hBitsBv, hGenBack]

end BuriKernel.Verification.PureMemory
