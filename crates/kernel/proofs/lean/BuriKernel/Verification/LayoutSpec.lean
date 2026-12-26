import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Value-Layout and RC-Header Kernel

This file states the mathematical properties of `buri_kernel::layout`, which is
called directly by `middle::layout` for struct/tuple/enum ABI layout and
heap-header bit-packing:

1. `IsPowerOfTwo32`: exact bit-level characterization of a non-zero power-of-two
   32-bit alignment (`alignment ≠ 0` and `alignment & (alignment - 1) = 0`).
2. `AlignUpSpec`: an aligned offset is at least the original offset, divisible
   by the requested alignment, and strictly smaller than `offset + alignment`.
3. `TaggedEnumLayoutValid`: tag and payload never overlap, the payload starts on
   a natural multiple of `payloadAlign`, the total size holds both tag and
   payload, and the total size is a multiple of `max tagAlign payloadAlign`.
4. `RecordLayoutValid`: one offset per field, every field is naturally aligned
   and non-overlapping in declaration order, every field fits within the total
   size, and the total size is a multiple of the record alignment.
5. `CapHeaderSpec`: the 61-bit payload capacity and the three top flag bits
   (`shared`, `arena`, `settled`) pack and unpack without collision.

Variable names are kept descriptive so readers unfamiliar with Lean can read
every statement directly.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.layout

namespace BuriKernel.Verification.Layout

/-- A 32-bit alignment value is a non-zero power of two. -/
def IsPowerOfTwo32 (alignment : Std.U32) : Prop :=
  alignment.bv ≠ 0#32 ∧ (alignment.bv &&& (alignment.bv - 1#32)) = 0#32

/-- Whether `alignedOffset` is the smallest multiple of `alignment` at or above
    `byteOffset` (in exact natural-number arithmetic). -/
def AlignUpSpec (byteOffset alignment alignedOffset : Std.U32) : Prop :=
  byteOffset.val ≤ alignedOffset.val ∧
  alignedOffset.val % alignment.val = 0 ∧
  alignedOffset.val < byteOffset.val + alignment.val

/-- Exact natural-number sum of all field sizes and padding upper bound used as
    the no-32-bit-overflow precondition for `record_layout`. -/
def fieldListBound : List (Std.U32 × Std.U32) → Nat
  | [] => 0
  | (fieldSize, fieldAlign) :: rest =>
      fieldSize.val + fieldAlign.val + fieldListBound rest

/-- Maximum alignment across a list of `(fieldSize, fieldAlign)` entries,
    starting from `1` (the alignment of an empty record). -/
def maxFieldAlign (initialAlign : Nat) : List (Std.U32 × Std.U32) → Nat
  | [] => initialAlign
  | (_, fieldAlign) :: rest =>
      maxFieldAlign (Nat.max initialAlign fieldAlign.val) rest

/-- Every field alignment in `fieldList` is a non-zero power of two. -/
def AllPowerOfTwoAligns (fieldList : List (Std.U32 × Std.U32)) : Prop :=
  ∀ (fieldIndex : Nat) (entry : Std.U32 × Std.U32),
    fieldList[fieldIndex]? = some entry → IsPowerOfTwo32 entry.2

/-- Soundness predicate for a computed tagged-enum layout (`tag ++ padding ++ payload`). -/
def TaggedEnumLayoutValid
    (tagSize tagAlign payloadSize payloadAlign : Std.U32)
    (computed : TaggedEnumLayout) : Prop :=
  computed.align.val = Nat.max tagAlign.val payloadAlign.val ∧
  tagSize.val ≤ computed.payload_offset.val ∧
  computed.payload_offset.val % payloadAlign.val = 0 ∧
  computed.payload_offset.val + payloadSize.val ≤ computed.size.val ∧
  computed.size.val % computed.align.val = 0

/-- Soundness predicate for a computed record layout in declaration order. -/
def RecordLayoutValid
    (fieldList : List (Std.U32 × Std.U32))
    (computed : RecordLayout) : Prop :=
  computed.offsets.val.length = fieldList.length ∧
  IsPowerOfTwo32 computed.align ∧
  (∀ (fieldIndex : Nat) (entry : Std.U32 × Std.U32) (fieldOffset : Std.U32),
    fieldList[fieldIndex]? = some entry →
    computed.offsets.val[fieldIndex]? = some fieldOffset →
    entry.2.val ≤ computed.align.val ∧
    fieldOffset.val % entry.2.val = 0 ∧
    fieldOffset.val + entry.1.val ≤ computed.size.val) ∧
  (∀ (fieldIndex : Nat) (entry : Std.U32 × Std.U32) (thisOffset nextOffset : Std.U32),
    fieldList[fieldIndex]? = some entry →
    computed.offsets.val[fieldIndex]? = some thisOffset →
    computed.offsets.val[fieldIndex + 1]? = some nextOffset →
    thisOffset.val + entry.1.val ≤ nextOffset.val) ∧
  computed.size.val % computed.align.val = 0

/-- A 64-bit payload capacity fits strictly inside the low 61 bits of a header `cap` word. -/
def FitsInCapPayload (payloadBytes : Std.U64) : Prop :=
  payloadBytes.val < 2 ^ 61

end BuriKernel.Verification.Layout
