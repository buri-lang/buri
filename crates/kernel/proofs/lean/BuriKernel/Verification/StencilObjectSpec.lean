import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Stencil Object Kernel

This file states the bitfield, addend-range, table-bounds, and Mach-O
load-command progress specifications for `buri_kernel::stencil_object`, called
directly by `crates/stencil/src/compiler/backend/stencil/{elf,object,elfobj,machobj}.rs`:

1. `MachoRelocInfoValid`: exact disjoint 32-bit `relocation_info` layout
   recovering `symbol_num`, `pcrel`, `length`, `extern_`, and `kind` with zero
   bitfield aliasing.
2. `MachoAddendInRange`: exact non-negative 24-bit signed `ARM64_RELOC_ADDEND`
   range `0 ≤ addend ≤ 0x7fffff`.
3. `Elf64RelaInfoValid`: exact disjoint 64-bit `Elf64_Rela::r_info` layout
   recovering `sym` in bits `63..32` and `r_type` in bits `31..0`.
4. `TableSpanInBounds`: exact overflow-free table span invariant
   `start = offset ∧ size = count * entry_size ∧ start + size ≤ file_len`.
5. `MachoCmdStepValid`: strict forward progress and end-bound invariant
   `pos + 8 ≤ next ∧ next ≤ endPos`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.stencil_object

namespace BuriKernel.Verification.StencilObject

/-- Exact disjoint bitfield specification of a 32-bit Mach-O `r_info` word. -/
def MachoRelocInfoValid (symbolNum : Std.U32) (pcrel : Bool) (length : Std.U32)
    (extern_ : Bool) (kind : Std.U32) (word : Std.U32) : Prop :=
  symbolNum.val < 2 ^ 24 ∧
  length.val < 4 ∧
  kind.val < 16 ∧
  (word.bv &&& 0x00ffffff#32) = symbolNum.bv ∧
  ((word.bv >>> 24) &&& 1#32) = (if pcrel then 1#32 else 0#32) ∧
  ((word.bv >>> 25) &&& 3#32) = length.bv ∧
  ((word.bv >>> 27) &&& 1#32) = (if extern_ then 1#32 else 0#32) ∧
  ((word.bv >>> 28) &&& 0xf#32) = kind.bv

/-- Exact non-negative 24-bit signed `ARM64_RELOC_ADDEND` range. -/
def MachoAddendInRange (addend : Std.I64) : Prop :=
  0 ≤ addend.val ∧ addend.val ≤ 0x7fffff

/-- Exact disjoint 64-bit `Elf64_Rela::r_info` field layout. -/
def Elf64RelaInfoValid (sym rType : Std.U32) (info : Std.U64) : Prop :=
  (info.bv >>> 32).truncate 32 = sym.bv ∧
  info.bv.truncate 32 = rType.bv

/-- Overflow-free, in-bounds table span specification. -/
def TableSpanInBounds (offset count entrySize : Std.U64) (fileLen : Std.Usize)
    (start size : Std.Usize) : Prop :=
  start.val = offset.val ∧
  size.val = count.val * entrySize.val ∧
  start.val + size.val ≤ fileLen.val

/-- Strict forward progress and end-bound specification for Mach-O load-command
    cursor advancement (`cmdsize ≥ 8` and `pos + cmdsize ≤ endPos`). -/
def MachoCmdStepValid (pos cmdsize endPos next : Std.Usize) : Prop :=
  8 ≤ cmdsize.val ∧
  next.val = pos.val + cmdsize.val ∧
  pos.val + 8 ≤ next.val ∧
  next.val ≤ endPos.val

end BuriKernel.Verification.StencilObject
