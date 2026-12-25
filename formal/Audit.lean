import Buri

/-!
# Axiom audit

Run with `lake env lean Audit.lean`. Every line must print
`[propext, Classical.choice, Quot.sound]` or a subset of it. If `sorryAx`
appears anywhere, a proof is admitted rather than checked.

The exhaustiveness and core type-certificate proofs now live in
`crates/kernel/proofs/lean/` and verify the Hax-extracted Rust kernel directly.
This directory keeps the standalone formalisation of `crates/verify`'s
linear-arithmetic certificate checker (`Buri.Verify.Cert`).
-/

open Buri

-- The verification certificate checker
#print axioms Buri.Verify.Term.beq_iff
#print axioms Buri.Verify.Fact.beq_iff
#print axioms Buri.Verify.Term.cmp_eq_iff
#print axioms Buri.Verify.Term.substTerm_eval
#print axioms Buri.Verify.Fact.substTerm_holds
#print axioms Buri.Verify.Term.normLinear_eval
#print axioms Buri.Verify.linearEq_sound
#print axioms Buri.Verify.check_sound
