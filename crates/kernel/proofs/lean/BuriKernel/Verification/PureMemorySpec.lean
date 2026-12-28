import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Runtime Allocator & Memory Layout Kernel

This file states the mathematical specifications for `buri_kernel::pure_memory`,
which is the exact `no_std` file `cli/runtime/pure_memory.rs` shared directly
between `cli/runtime/{allocator,memory}.rs`, `cli/src/lib.rs`, and `crates/kernel`
(zero mirrored model).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.pure_memory

namespace BuriKernel.Verification.PureMemory

/-- Mathematical size-class block size for slab class `c` (`0 ≤ c < 28`).
    Classes `0..7` are 16-byte linear steps (`16..128`); classes `8..27` are
    four classes per power-of-two doubling up to `4096`. -/
def allocClassSizeSpec (c : Nat) : Nat :=
  if c < 28 then
    if c < 8 then
      (c + 1) * 16
    else
      let k := c - 8
      let e := 7 + k / 4
      2 ^ e + (k % 4 + 1) * 2 ^ (e - 2)
  else
    16

/-- Mathematical growth capacity specification:
    `max (max needed (min (2 * (oldCap % 2^61)) (2^64 - 1))) 64`. -/
def grownCapacitySpec (needed oldCap : Nat) : Nat :=
  max (max needed (min (2 * (oldCap % 2 ^ 61)) (2 ^ 64 - 1))) 64

/-- Whether a `u64` flag word only has bits in the top 3 flag positions (`61..63`). -/
def ValidCapFlags (flags : Std.U64) : Prop :=
  (flags.bv &&& 0x1fff_ffff_ffff_ffff#64) = 0#64

end BuriKernel.Verification.PureMemory
