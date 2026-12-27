import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Shared Pure Ryū Arithmetic Kernel

This file states the table-bounds specification for `buri_kernel::pure_ryu`,
which is the exact `no_std` file `cli/runtime/pure_ryu.rs` shared directly
between `cli/runtime/ryu.rs` and `crates/kernel` (zero mirrored model).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.pure_ryu

namespace BuriKernel.Verification.PureRyu

/-- Mathematical formula for Ryū's inverse-table index `q` when `e2 ≥ 0`:
    `floor((e2 * 78913) / 2^18) - (if e2 > 3 then 1 else 0)`. -/
def ryuInvIndexSpec (e2 : Nat) : Nat :=
  (e2 * 78913) / 262144 - (if e2 > 3 then 1 else 0)

/-- Mathematical formula for Ryū's forward-table index `i` when `negE2 = -e2 > 0`:
    `negE2 - (floor((negE2 * 732923) / 2^20) - (if negE2 > 1 then 1 else 0))`. -/
def ryuFwdIndexSpec (negE2 : Nat) : Nat :=
  negE2 - ((negE2 * 732923) / 1048576 - (if negE2 > 1 then 1 else 0))

end BuriKernel.Verification.PureRyu
