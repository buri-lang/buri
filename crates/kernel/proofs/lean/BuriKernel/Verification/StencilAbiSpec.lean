import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Stencil ABI Kernel

This file specifies the exact mathematical contracts for
`buri_kernel::stencil_abi`, called directly by
`crates/stencil/src/compiler/backend/stencil/{abi.rs, rtcall.rs}`:

1. `maxIntArgsVal`: 5 for SysV x86-64 (`is_x86_64 = true`) and 7 for AAPCS64
   (`is_x86_64 = false`).
2. `ArgSlotSpec`: `ArgSlot.Reg i` with `i = arg_idx < maxIntArgsVal` or
   `ArgSlot.Stack s` with `s = arg_idx - maxIntArgsVal` when
   `arg_idx ≥ maxIntArgsVal`.
3. `RtSlotOffsetSpec`: `off = scratch_base + word_idx * 8` with no `u32`
   overflow.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.stencil_abi

namespace BuriKernel.Verification.StencilAbi

/-- Mathematical register-capacity limit for the target ISA:
    5 on SysV x86-64, 7 on AAPCS64. -/
def maxIntArgsVal (is_x86_64 : Bool) : Nat :=
  if is_x86_64 then 5 else 7

/-- Exact specification of `stencil_abi.classify_arg_slot arg_idx is_x86_64`. -/
def ArgSlotSpec (arg_idx : Std.Usize) (is_x86_64 : Bool) (slot : ArgSlot) : Prop :=
  match slot with
  | ArgSlot.Reg i => i = arg_idx ∧ i.val < maxIntArgsVal is_x86_64
  | ArgSlot.Stack s =>
      maxIntArgsVal is_x86_64 ≤ arg_idx.val ∧
      s.val = arg_idx.val - maxIntArgsVal is_x86_64

/-- Exact specification of a successful `stencil_abi.rt_slot_offset` result. -/
def RtSlotOffsetSpec (scratch_base word_idx off : Std.U32) : Prop :=
  off.val = scratch_base.val + word_idx.val * 8

end BuriKernel.Verification.StencilAbi
