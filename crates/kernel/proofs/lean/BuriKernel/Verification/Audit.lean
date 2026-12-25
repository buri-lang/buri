import BuriKernel

/-!
# Axiom Audit for `buri-kernel` Proofs

Run `lake env lean BuriKernel/Verification/Audit.lean` and inspect the output
to verify that every exported theorem depends only on Lean's standard axioms
(`propext`, `Classical.choice`, `Quot.sound`) — never `sorryAx`.
-/

#print axioms BuriKernel.Verification.Exhaustiveness.plainly_covered_finite_sound
#print axioms BuriKernel.Verification.Exhaustiveness.specialize_row_sound
#print axioms BuriKernel.Verification.Exhaustiveness.specialize_matrix_sound
#print axioms BuriKernel.Verification.Exhaustiveness.default_row_sound
#print axioms BuriKernel.Verification.Exhaustiveness.default_matrix_sound
#print axioms BuriKernel.Verification.Exhaustiveness.single_column_matrix_spec
#print axioms BuriKernel.Verification.Exhaustiveness.expand_top_disjuncts_sound
#print axioms BuriKernel.Verification.Exhaustiveness.is_useful_false_implies_covered
#print axioms BuriKernel.Verification.Exhaustiveness.is_exhaustive_sound
