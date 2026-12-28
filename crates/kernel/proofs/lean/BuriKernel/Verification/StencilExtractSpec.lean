import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Stencil Extractor Classifiers & Rewriters

This file specifies the ARM64 and x86-64 bitfield predicates and instruction
transformers in `buri_kernel::stencil_extract`, called directly by
`crates/stencil/src/compiler/backend/stencil/{extract.rs, x86.rs}`:

1. ARM64 register-offset load/store classification (`isArm64LsRegOffset`),
   unsigned-offset encoding (`isArm64LsUnsignedOffset`), and access scale.
2. ARM64 conditional branch classification (`isArm64BCond`, `isArm64CbzCbnz`).
3. ARM64 `ADD`/`ADDS`/`SUB`/`SUBS` shifted-register & immediate bitfield specs.
4. x86-64 `REX.W` prefix (`isX86RexW`) and RIP-relative `ModRM` (`isX86RipModrm`)
   specifications, plus displacement span bounds (`RipDispSpanValid`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.stencil_extract

namespace BuriKernel.Verification.StencilExtract

/-! ## ARM64 Bitfield Extractors & Classifiers -/

/-- Destination / target register field (`Rd` / `Rt`, bits `0..4`). -/
def arm64Rd (w : BitVec 32) : BitVec 32 :=
  w &&& 31#32

/-- Base / first source register field (`Rn`, bits `5..9`). -/
def arm64Rn (w : BitVec 32) : BitVec 32 :=
  (w >>> 5) &&& 31#32

/-- Second source / third register field (`Ra`, bits `10..14`). -/
def arm64Ra (w : BitVec 32) : BitVec 32 :=
  (w >>> 10) &&& 31#32

/-- Second source / index register field (`Rm`, bits `16..20`). -/
def arm64Rm (w : BitVec 32) : BitVec 32 :=
  (w >>> 16) &&& 31#32

/-- Unsigned 12-bit immediate field (`imm12`, bits `10..21`). -/
def arm64Imm12 (w : BitVec 32) : BitVec 32 :=
  (w >>> 10) &&& 4095#32

/-- ARM64 `b.cond` instruction (`bits 31:24 = 0x54`, `bit 4 = 0`). -/
def isArm64BCond (w : BitVec 32) : Bool :=
  (w &&& 0xff000010#32) == 0x54000000#32

/-- ARM64 `cbz`/`cbnz` instruction (`bits 30:25 = 0b011010`). -/
def isArm64CbzCbnz (w : BitVec 32) : Bool :=
  (w &&& 0x7e000000#32) == 0x34000000#32

/-- ARM64 register-offset load/store (`LDR`/`STR [Xn, Xm]`, scalar or SIMD). -/
def isArm64LsRegOffset (w : BitVec 32) : Bool :=
  (w &&& 0x3b200c00#32) == 0x38200800#32

/-- ARM64 unsigned-offset load/store (`LDR`/`STR [Xn, #uimm]`, scalar or SIMD). -/
def isArm64LsUnsignedOffset (w : BitVec 32) : Bool :=
  (w &&& 0x3b000000#32) == 0x39000000#32

/-- Exact access-size log2 formula for ARM64 load/store instructions. -/
def arm64LsScaleLog (w : BitVec 32) : BitVec 32 :=
  ((w >>> 30) &&& 3#32) ||| ((((w >>> 26) &&& 1#32) &&& ((w >>> 23) &&& 1#32)) <<< 2)

/-- ARM64 instructions guaranteed to read no GPRs (`b`, `b.cond`, `nop`/hint, `brk`). -/
def isArm64NoGprRead (w : BitVec 32) : Bool :=
  ((w &&& 0xfc000000#32) == 0x14000000#32) ||
  ((w &&& 0xff000010#32) == 0x54000000#32) ||
  ((w &&& 0xfffff01f#32) == 0xd503201f#32) ||
  ((w &&& 0xffe0001f#32) == 0xd4200000#32)

/-- ARM64 `bl` (branch with link) instruction. -/
def isArm64Bl (w : BitVec 32) : Bool :=
  (w &&& 0xfc000000#32) == 0x94000000#32

/-- Conservative 4-field GPR match for ARM64 instructions. -/
def arm64AnyRegFieldEq (w r : BitVec 32) : Bool :=
  (arm64Rd w == r) || (arm64Rn w == r) || (arm64Ra w == r) || (arm64Rm w == r)

/-! ## x86-64 Bitfield & Bounds Specifications -/

/-- x86-64 `REX.W` prefix (`0x48..=0x4f`). -/
def isX86RexW (b : BitVec 8) : Bool :=
  (b &&& 0xf8#8) == 0x48#8

/-- x86-64 RIP-relative `ModRM` byte (`mod = 00`, `r/m = 101`). -/
def isX86RipModrm (b : BitVec 8) : Bool :=
  (b &&& 0xc7#8) == 0x05#8

/-- Valid x86-64 4-byte RIP-relative displacement span inside `[0, codeLen]`
    with at least `prefixBytes` preceding bytes. -/
def RipDispSpanValid (dispOff prefixBytes codeLen startOff endOff : Std.Usize) : Prop :=
  startOff = dispOff ∧
  endOff.val = dispOff.val + 4 ∧
  prefixBytes.val ≤ startOff.val ∧
  startOff.val + 4 ≤ codeLen.val

end BuriKernel.Verification.StencilExtract
