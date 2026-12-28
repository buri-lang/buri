import BuriKernel.Extraction

/-!
# Formal Specifications for Buri's Runtime JIT Loader Kernel (`cli/runtime/pure_loader.rs`)

Specifies the four safety invariants proven directly on the Hax-extracted
production Rust code (`buri_kernel.pure_loader.*`) shared with
`cli/runtime/loader.rs`:

1. `PageAlignUpSpec`: checked power-of-two page alignment produces an offset
   `≥ size`, divisible by `page`, and strictly `< size + page`.
2. `WxLayoutNonOverlappingSpec`: `compute_wx_layout` produces pairwise
   non-overlapping, page-aligned W^X regions (`[0, text_len)`,
   `[const_at, const_at + consts_len)`, `[data_at, data_at + data_len)`) with
   no `usize` overflow and all regions bounded by `total`.
3. `ReaderTakeSpanSpec`: `reader_take_span` returns `(start, next)` with
   `start = pos`, `next = pos + n` (in unbounded `Nat`, no overflow), and
   `next ≤ len`.
4. `arm64B26ImmBytes`: decodes the signed 26-bit PC-relative byte displacement
   from an encoded ARM64 `b <imm26>` instruction word (`signExtend 64 (imm26) <<< 2`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc

namespace BuriKernel.Verification.PureLoader

/-- Specification for `pure_loader::page_align_up`: `page` is a non-zero power
    of two, `size ≤ aligned`, `aligned % page = 0`, and `aligned < size + page`. -/
def PageAlignUpSpec (size page aligned : Std.Usize) : Prop :=
  0 < page.val ∧
  (page.bv &&& (page.bv - 1#System.Platform.numBits)) = 0#System.Platform.numBits ∧
  size.val ≤ aligned.val ∧
  aligned.val % page.val = 0 ∧
  aligned.val < size.val + page.val

/-- Specification for `pure_loader::compute_wx_layout`: `page` is a non-zero
    power of two, `text_len ≤ const_at`, `const_at + consts_len ≤ data_at`,
    `data_at + data_len ≤ total` (in unbounded `Nat`, guaranteeing pairwise
    non-overlapping W^X regions), and `const_at`, `data_at`, `total` are all
    multiples of `page`. -/
def WxLayoutNonOverlappingSpec
    (text_len consts_len data_len page : Std.Usize)
    (layout : buri_kernel.pure_loader.WxLayout) : Prop :=
  0 < page.val ∧
  (page.bv &&& (page.bv - 1#System.Platform.numBits)) = 0#System.Platform.numBits ∧
  text_len.val ≤ layout.const_at.val ∧
  layout.const_at.val + consts_len.val ≤ layout.data_at.val ∧
  layout.data_at.val + data_len.val ≤ layout.total.val ∧
  layout.const_at.val % page.val = 0 ∧
  layout.data_at.val % page.val = 0 ∧
  layout.total.val % page.val = 0

/-- Specification for `pure_loader::reader_take_span`: `start = pos`,
    `next = pos + n` without `usize` overflow, and `next ≤ len`. -/
def ReaderTakeSpanSpec (pos n len start next : Std.Usize) : Prop :=
  start.val = pos.val ∧
  next.val = pos.val + n.val ∧
  next.val ≤ len.val

/-- Decodes the signed 26-bit PC-relative byte displacement from an ARM64
    `b <imm26>` instruction word (`signExtend 64 (word[25:0]) <<< 2`). -/
def arm64B26ImmBytes (word : BitVec 32) : BitVec 64 :=
  BitVec.signExtend 64 ((word &&& 0x03ffffff#32).truncate 26) <<< 2

end BuriKernel.Verification.PureLoader
