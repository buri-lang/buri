import BuriKernel.Extraction
import BuriKernel.Verification.VerifyCoreSpec

/-!
# First-Principles Operational Semantics and Specification for Buri's VC Kernel

This file defines the mathematical semantics for `buri_kernel::verify_vc`:

1. `VcEnv := Nat → Int`: mathematical integer valuation of every variable slot.
2. `FactHolds` / `FactsHold`: exact mathematical meaning of every `VcFact`.
3. `DivSafe`, `ArithInRange`, `NegInRange`, `OpSafe`: exact safety obligations
   for elided overflow checks, elided division checks, elided list-bounds
   checks, and `AssertGoal` obligations.
4. `EvalOp`, `EvalOps`, `OpsSafe`, `ProgramSafeAndEnsures`: big-step
   operational semantics and full-program safety + `ensures` postcondition
   specification over flat-indexed `VcNode` CFGs.
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.verify_core
open buri_kernel.verify_vc
open BuriKernel.Verification.VerifyCore

namespace BuriKernel.Verification.VerifyVc

/-- Mathematical integer valuation of every variable slot. -/
abbrev VcEnv := Nat → Int

/-- Functional update of a single variable slot in `env`. -/
def envUpdate (env : VcEnv) (dst : Nat) (v : Int) : VcEnv :=
  fun x => if x = dst then v else env x

/-- Exact mathematical meaning of a single `VcFact` under `env`. -/
def FactHolds (env : VcEnv) (f : VcFact) : Prop :=
  match f with
  | .Bounds var lo hi => lo.val ≤ env var.val ∧ env var.val ≤ hi.val
  | .NeConst var val => env var.val ≠ val.val
  | .LtVar lhs rhs => env lhs.val < env rhs.val
  | .LeVar lhs rhs => env lhs.val ≤ env rhs.val
  | .EqVar lhs rhs => env lhs.val = env rhs.val
  | .DiffLe lhs rhs offset => env lhs.val - env rhs.val ≤ offset.val

/-- All facts in `fs` hold simultaneously under `env`. -/
def FactsHold (env : VcEnv) (fs : List VcFact) : Prop :=
  ∀ f ∈ fs, FactHolds env f

/-- Exact mathematical integer evaluation of a `VcArithOp`. -/
def EvalArith (op : VcArithOp) (a b : Int) : Int :=
  match op with
  | .Add => a + b
  | .Sub => a - b
  | .Mul => a * b
  | .Div => Int.tdiv a b
  | .Rem => Int.tmod a b

/-- Division / remainder safety: divisor is non-zero and (for signed kinds)
    cannot trigger `MIN / -1` overflow. -/
def DivSafe (env : VcEnv) (kind : VerifyIntKind) (lhs rhs : Std.Usize) : Prop :=
  env rhs.val ≠ 0 ∧
  ((VerifyIntRange kind).1 < 0 →
    ¬ (env lhs.val = (VerifyIntRange kind).1 ∧ env rhs.val = -1))

/-- Arithmetic result fits in `VerifyIntRange kind`, and division/remainder is
    also division-safe. -/
def ArithInRange (env : VcEnv) (op : VcArithOp) (kind : VerifyIntKind)
    (lhs rhs : Std.Usize) : Prop :=
  (VerifyIntRange kind).1 ≤ EvalArith op (env lhs.val) (env rhs.val) ∧
  EvalArith op (env lhs.val) (env rhs.val) ≤ (VerifyIntRange kind).2 ∧
  ((op = .Div ∨ op = .Rem) → DivSafe env kind lhs rhs)

/-- Unary negation result fits in `VerifyIntRange kind`. -/
def NegInRange (env : VcEnv) (kind : VerifyIntKind) (src : Std.Usize) : Prop :=
  (VerifyIntRange kind).1 ≤ -(env src.val) ∧
  -(env src.val) ≤ (VerifyIntRange kind).2

/-- Safety and assertion obligations for executing one `VcOp` under `env`. -/
def OpSafe (env : VcEnv) (op : VcOp) : Prop :=
  match op with
  | .Const _ _ => True
  | .Copy _ _ => True
  | .Arith _ aop kind lhs rhs elide_overflow elide_div =>
      (elide_overflow = true → ArithInRange env aop kind lhs rhs) ∧
      (elide_div = true → DivSafe env kind lhs rhs)
  | .Neg _ kind src elide_overflow =>
      elide_overflow = true → NegInRange env kind src
  | .ListAt _ len_var idx_var elide_bounds =>
      elide_bounds = true → 0 ≤ env idx_var.val ∧ env idx_var.val < env len_var.val
  | .Cmp _ _ _ _ => True
  | .AssertGoal fact => FactHolds env fact

/-- Big-step operational semantics of a single `VcOp`. -/
def EvalOp (env : VcEnv) (op : VcOp) (env' : VcEnv) : Prop :=
  match op with
  | .Const dst val => env' = envUpdate env dst.val val.val
  | .Copy dst src => env' = envUpdate env dst.val (env src.val)
  | .Arith dst aop _ lhs rhs _ _ =>
      env' = envUpdate env dst.val (EvalArith aop (env lhs.val) (env rhs.val))
  | .Neg dst _ src _ => env' = envUpdate env dst.val (-(env src.val))
  | .ListAt dst _ _ _ => ∃ v : Int, env' = envUpdate env dst.val v
  | .Cmp dst cmpOp lhs rhs =>
      env' = envUpdate env dst.val
        (if EvalCmpOp cmpOp (env lhs.val) (env rhs.val) then 1 else 0)
  | .AssertGoal _ => env' = env

/-- Big-step operational semantics of a sequence of `VcOp`s. -/
def EvalOps (env : VcEnv) : List VcOp → VcEnv → Prop
  | [], env' => env' = env
  | op :: rest, env' => ∃ env1, EvalOp env op env1 ∧ EvalOps env1 rest env'

/-- Every instruction in `ops` is safe along every execution from `env`. -/
def OpsSafe (env : VcEnv) : List VcOp → Prop
  | [] => True
  | op :: rest => OpSafe env op ∧ ∀ env1, EvalOp env op env1 → OpsSafe env1 rest

/-- Full-program operational safety and `ensures` postcondition validity
    within `fuel` basic-block transitions. -/
def ProgramSafeAndEnsures (nodes : Slice VcNode) (root : Std.Usize)
    (env : VcEnv) : Nat → Prop
  | 0 => False
  | fuel + 1 =>
      ∃ (hR : root.val < nodes.val.length),
        let n := nodes.val[root.val]'hR
        OpsSafe env n.ops.val ∧
        ∀ env', EvalOps env n.ops.val env' →
          match n.term with
          | .Return _ post => FactHolds env' post
          | .Branch lhs rhs op then_idx else_idx =>
              (EvalCmpOp op (env' lhs.val) (env' rhs.val) = true →
                ProgramSafeAndEnsures nodes then_idx env' fuel) ∧
              (EvalCmpOp op (env' lhs.val) (env' rhs.val) = false →
                ProgramSafeAndEnsures nodes else_idx env' fuel)

end BuriKernel.Verification.VerifyVc
