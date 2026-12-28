import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Verifier TCB Core Kernel

This file states the mathematical specifications for `buri_kernel::verify_core`,
called directly by `crates/verify/src/{cycles,domain,extract,refinement}.rs`:

1. `VerifyIntRange`: exact two's-complement / unsigned mathematical `[min, max]`
   interval for every `VerifyIntKind`.
2. `EvalCmpOp` / `EvalFactShape`: mathematical semantics of comparison operators
   and normalized verifier facts over `Int`.
3. `CsrEdge` / `CsrPath`: directed edges and directed walks in a CSR call graph
   `(starts, targets)`.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.verify_core

namespace BuriKernel.Verification.VerifyCore

/-- Exact mathematical `(min, max)` bounds for each `VerifyIntKind`. -/
def VerifyIntRange : VerifyIntKind → Int × Int
  | .I8   => (-(2 ^ 7),   (2 ^ 7) - 1)
  | .I16  => (-(2 ^ 15),  (2 ^ 15) - 1)
  | .I32  => (-(2 ^ 31),  (2 ^ 31) - 1)
  | .I64  => (-(2 ^ 63),  (2 ^ 63) - 1)
  | .I128 => (-(2 ^ 127), (2 ^ 127) - 1)
  | .U8   => (0, (2 ^ 8) - 1)
  | .U16  => (0, (2 ^ 16) - 1)
  | .U32  => (0, (2 ^ 32) - 1)
  | .U64  => (0, (2 ^ 64) - 1)

/-- Mathematical integer evaluation of a `VerifyCmpOp`. -/
def EvalCmpOp (op : VerifyCmpOp) (a b : Int) : Bool :=
  match op with
  | .Eq => decide (a = b)
  | .Ne => decide (a ≠ b)
  | .Lt => decide (a < b)
  | .Le => decide (a ≤ b)
  | .Gt => decide (a > b)
  | .Ge => decide (a ≥ b)

/-- Mathematical integer proposition represented by a `VerifyFactShape`. -/
def EvalFactShape (shape : VerifyFactShape) (a b : Int) : Prop :=
  match shape with
  | .Eq => a = b
  | .Ne => a ≠ b
  | .Lt => a < b
  | .Le => a ≤ b
  | .GtSwapped => b < a
  | .GeSwapped => b ≤ a

/-- A directed edge `u → v` in a CSR graph `(starts, targets)`. -/
def CsrEdge (starts targets : Slice Std.U32) (u v : Nat) : Prop :=
  ∃ (hU : u < starts.val.length) (hU1 : u + 1 < starts.val.length) (e : Nat)
    (hE : e < targets.val.length),
    (starts.val[u]'hU).val ≤ e ∧
    e < (starts.val[u + 1]'hU1).val ∧
    (targets.val[e]'hE).val = v

/-- A directed walk `u →* v` of zero or more edges in a CSR graph. -/
inductive CsrPath (starts targets : Slice Std.U32) : Nat → Nat → Prop where
  | refl (u : Nat) : CsrPath starts targets u u
  | step {u w v : Nat} :
      CsrEdge starts targets u w →
      CsrPath starts targets w v →
      CsrPath starts targets u v

end BuriKernel.Verification.VerifyCore
