import BuriKernel.Extraction

/-!
# First-Principles Specification for Buri's Narrowing & Range-Length Guards

This file states the mathematical specifications for `buri_kernel::narrow_guard`,
called directly by `crates/middle/src/compiler/middle/{narrow.rs,lower/lists.rs}`:

1. `I64_MIN_INT`, `I64_MAX_INT`, `LONGEST_RANGE_INT`: exact mathematical `Int`
   bounds for `i64` and `LONGEST_RANGE = 2^47`.
2. `SatisfiesUpperBound` / `SatisfiesLowerBound`: mathematical inequality
   semantics for strict and non-strict upper/lower bounds on `Int`.
3. `ExactRangeLen`: exact mathematical count of integers in `[start, finish)`
   (`inclusive = false`) or `[start, finish]` (`inclusive = true`).
-/

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open buri_kernel.narrow_guard

namespace BuriKernel.Verification.NarrowGuard

/-- Exact mathematical minimum value of signed 64-bit two's-complement `i64`. -/
def I64_MIN_INT : Int := -(2 ^ 63)

/-- Exact mathematical maximum value of signed 64-bit two's-complement `i64`. -/
def I64_MAX_INT : Int := (2 ^ 63) - 1

/-- Exact mathematical value of `LONGEST_RANGE = 2^47`. -/
def LONGEST_RANGE_INT : Int := 2 ^ 47

/-- Mathematical upper-bound predicate on `x : Int`:
    when `has_upper_bound = true`, `x < upper_bound` (strict) or
    `x ≤ upper_bound` (non-strict). -/
def SatisfiesUpperBound
    (x : Int) (has_upper_bound : Bool) (upper_bound : Int) (is_strict : Bool) : Prop :=
  has_upper_bound = true → (if is_strict then x < upper_bound else x ≤ upper_bound)

/-- Mathematical lower-bound predicate on `x : Int`:
    when `has_lower_bound = true`, `lower_bound < x` (strict) or
    `lower_bound ≤ x` (non-strict). -/
def SatisfiesLowerBound
    (x : Int) (has_lower_bound : Bool) (lower_bound : Int) (is_strict : Bool) : Prop :=
  has_lower_bound = true → (if is_strict then lower_bound < x else lower_bound ≤ x)

/-- Exact mathematical count of integers in `[start, finish)` (`inclusive = false`)
    or `[start, finish]` (`inclusive = true`). -/
def ExactRangeLen (start finish : Int) (inclusive : Bool) : Int :=
  if inclusive then
    if start > finish then 0 else finish - start + 1
  else
    if start ≥ finish then 0 else finish - start

end BuriKernel.Verification.NarrowGuard
