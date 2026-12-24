import Buri

/-!
# Verification certificate test-vector generator

Runs `Buri.Verify.check` over a deterministic corpus of valid and intentionally
invalid proof certificates covering every single one of the 28 `Proof`
constructors (plus multi-step composite derivations) and writes the verdicts to
`formal/vectors/cert.txt`, where `cli/tests/vectors/lean.rs` replays them
against `crates/verify/src/cert.rs`.

Regenerate with:

```sh
cd formal && lake env lean --run CertVectors.lean
```
-/

open Buri.Verify

namespace BuriCertVectors

/-! ## S-expression printer -/

mutual

def renderTerm : Term → String
  | .const n => s!"(c {n})"
  | .var id => s!"(v {id})"
  | .add a b => s!"(add {renderTerm a} {renderTerm b})"
  | .sub a b => s!"(sub {renderTerm a} {renderTerm b})"
  | .mul a b => s!"(mul {renderTerm a} {renderTerm b})"
  | .tdiv a b => s!"(tdiv {renderTerm a} {renderTerm b})"
  | .app fnId [] => s!"(app {fnId})"
  | .app fnId args => s!"(app {fnId} {renderTermList args})"

def renderTermList : List Term → String
  | [] => ""
  | [t] => renderTerm t
  | t :: ts => s!"{renderTerm t} {renderTermList ts}"

end

def renderFact : Fact → String
  | .eq a b => s!"(eq {renderTerm a} {renderTerm b})"
  | .ne a b => s!"(ne {renderTerm a} {renderTerm b})"
  | .le a b => s!"(le {renderTerm a} {renderTerm b})"
  | .lt a b => s!"(lt {renderTerm a} {renderTerm b})"
  | .boolTrue t => s!"(true {renderTerm t})"
  | .boolFalse t => s!"(false {renderTerm t})"

def renderEnv (env : List Fact) : String :=
  "(" ++ String.intercalate " " (env.map renderFact) ++ ")"

mutual

def renderProof : Proof → String
  | .given idx => s!"(given {idx})"
  | .refl t => s!"(refl {renderTerm t})"
  | .sym p => s!"(sym {renderProof p})"
  | .transEq p1 p2 => s!"(trans_eq {renderProof p1} {renderProof p2})"
  | .cong fnId [] => s!"(cong {fnId})"
  | .cong fnId args => s!"(cong {fnId} {renderProofList args})"
  | .subst peq ptarget => s!"(subst {renderProof peq} {renderProof ptarget})"
  | .constLe a b => s!"(const_le {a} {b})"
  | .constNe a b => s!"(const_ne {a} {b})"
  | .eqToLe p => s!"(eq_to_le {renderProof p})"
  | .ltToLeSucc p => s!"(lt_to_le_succ {renderProof p})"
  | .leSuccToLt p => s!"(le_succ_to_lt {renderProof p})"
  | .ltToLe p => s!"(lt_to_le {renderProof p})"
  | .ltToNe p => s!"(lt_to_ne {renderProof p})"
  | .neSym p => s!"(ne_sym {renderProof p})"
  | .transLe p1 p2 => s!"(trans_le {renderProof p1} {renderProof p2})"
  | .transLtLe p1 p2 => s!"(trans_lt_le {renderProof p1} {renderProof p2})"
  | .transLeLt p1 p2 => s!"(trans_le_lt {renderProof p1} {renderProof p2})"
  | .addLe p1 p2 => s!"(add_le {renderProof p1} {renderProof p2})"
  | .mulConstLe k p => s!"(mul_const_le {k} {renderProof p})"
  | .mulNonNegBounds aLo aHi bLo bHi =>
      s!"(mul_non_neg_bounds {renderProof aLo} {renderProof aHi} {renderProof bLo} {renderProof bHi})"
  | .mulNonNeg aLo bLo => s!"(mul_non_neg {renderProof aLo} {renderProof bLo})"
  | .linearNorm a b => s!"(linear_norm {renderTerm a} {renderTerm b})"
  | .tdivShrink aPos bGe2 => s!"(tdiv_shrink {renderProof aPos} {renderProof bGe2})"
  | .tdivNonNeg aNn bPos => s!"(tdiv_non_neg {renderProof aNn} {renderProof bPos})"
  | .contradictionLt p goal => s!"(contradiction_lt {renderProof p} {renderFact goal})"
  | .contradictionEqNe pEq pNe goal =>
      s!"(contradiction_eq_ne {renderProof pEq} {renderProof pNe} {renderFact goal})"
  | .contradictionBool pT pF goal =>
      s!"(contradiction_bool {renderProof pT} {renderProof pF} {renderFact goal})"
  | .leNeToLt pLe pNe =>
      s!"(le_ne_to_lt {renderProof pLe} {renderProof pNe})"

def renderProofList : List Proof → String
  | [] => ""
  | [p] => renderProof p
  | p :: ps => s!"{renderProof p} {renderProofList ps}"

end

/-! ## Test cases -/

structure Case where
  name : String
  expectOk : Bool
  env : List Fact
  proof : Proof

private def c (n : Int) : Term := .const n
private def v (id : Nat) : Term := .var id
private def x : Term := v 0
private def y : Term := v 1
private def z : Term := v 2
private def w : Term := v 3

def cases : List Case :=
  [ -- 1. given
    { name := "given_ok_first", expectOk := true,
      env := [.le (c 0) x], proof := .given 0 },
    { name := "given_ok_second", expectOk := true,
      env := [.le (c 0) x, .boolTrue (.app 1 [x])], proof := .given 1 },
    { name := "given_err_empty", expectOk := false,
      env := [], proof := .given 0 },
    { name := "given_err_oob", expectOk := false,
      env := [.eq x y, .lt y z], proof := .given 2 },

    -- 2. refl
    { name := "refl_ok_const", expectOk := true,
      env := [], proof := .refl (c 42) },
    { name := "refl_ok_complex", expectOk := true,
      env := [],
      proof := .refl (.add (.mul (c 2) (.tdiv x (.sub y (c 1)))) (.app 5 [z, c (-3)])) },

    -- 3. sym
    { name := "sym_ok", expectOk := true,
      env := [.eq x y], proof := .sym (.given 0) },
    { name := "sym_err_not_eq", expectOk := false,
      env := [.le x y], proof := .sym (.given 0) },
    { name := "sym_err_inner_fail", expectOk := false,
      env := [], proof := .sym (.given 0) },

    -- 4. transEq
    { name := "trans_eq_ok", expectOk := true,
      env := [.eq x y, .eq y z], proof := .transEq (.given 0) (.given 1) },
    { name := "trans_eq_err_mismatch", expectOk := false,
      env := [.eq x y, .eq w z], proof := .transEq (.given 0) (.given 1) },
    { name := "trans_eq_err_wrong_kind", expectOk := false,
      env := [.eq x y, .le y z], proof := .transEq (.given 0) (.given 1) },

    -- 5. cong
    { name := "cong_ok_nullary", expectOk := true,
      env := [], proof := .cong 7 [] },
    { name := "cong_ok_binary", expectOk := true,
      env := [.eq x y], proof := .cong 3 [.given 0, .refl z] },
    { name := "cong_err_non_eq_arg", expectOk := false,
      env := [.eq x y, .le y z], proof := .cong 3 [.given 0, .given 1] },
    { name := "cong_err_failing_arg", expectOk := false,
      env := [.eq x y], proof := .cong 3 [.given 0, .given 9] },

    -- 6. subst
    { name := "subst_ok_le", expectOk := true,
      env := [.eq x (.add y (c 1)), .le (.mul (c 2) x) z],
      proof := .subst (.given 0) (.given 1) },
    { name := "subst_ok_bool_true", expectOk := true,
      env := [.eq (.app 1 [x]) (.app 1 [y]), .boolTrue (.app 1 [x])],
      proof := .subst (.given 0) (.given 1) },
    { name := "subst_ok_bool_false_multi", expectOk := true,
      env := [.eq x y, .boolFalse (.app 2 [x, .add x (c 1)])],
      proof := .subst (.given 0) (.given 1) },
    { name := "subst_ok_compound_lhs", expectOk := true,
      env := [.eq (.add x (c 1)) z, .lt (.add (.add x (c 1)) (.tdiv (.add x (c 1)) (c 2))) w],
      proof := .subst (.given 0) (.given 1) },
    { name := "subst_ok_no_match", expectOk := true,
      env := [.eq x y, .ne z w],
      proof := .subst (.given 0) (.given 1) },
    { name := "subst_err_not_eq", expectOk := false,
      env := [.le x y, .lt x z],
      proof := .subst (.given 0) (.given 1) },
    { name := "subst_err_target_fail", expectOk := false,
      env := [.eq x y],
      proof := .subst (.given 0) (.given 5) },

    -- 7. constLe
    { name := "const_le_ok_lt", expectOk := true,
      env := [], proof := .constLe (-5) 3 },
    { name := "const_le_ok_eq", expectOk := true,
      env := [], proof := .constLe 0 0 },
    { name := "const_le_err_gt", expectOk := false,
      env := [], proof := .constLe 4 3 },
    { name := "const_le_err_neg", expectOk := false,
      env := [], proof := .constLe (-1) (-2) },

    -- 8. constNe
    { name := "const_ne_ok", expectOk := true,
      env := [], proof := .constNe 0 1 },
    { name := "const_ne_ok_neg", expectOk := true,
      env := [], proof := .constNe (-3) 3 },
    { name := "const_ne_err_eq", expectOk := false,
      env := [], proof := .constNe 7 7 },

    -- 9. eqToLe
    { name := "eq_to_le_ok", expectOk := true,
      env := [.eq x y], proof := .eqToLe (.given 0) },
    { name := "eq_to_le_err_ne", expectOk := false,
      env := [.ne x y], proof := .eqToLe (.given 0) },

    -- 10. ltToLeSucc
    { name := "lt_to_le_succ_ok", expectOk := true,
      env := [.lt x y], proof := .ltToLeSucc (.given 0) },
    { name := "lt_to_le_succ_err_le", expectOk := false,
      env := [.le x y], proof := .ltToLeSucc (.given 0) },

    -- 11. leSuccToLt
    { name := "le_succ_to_lt_ok", expectOk := true,
      env := [.le (.add x (c 1)) y], proof := .leSuccToLt (.given 0) },
    { name := "le_succ_to_lt_err_const2", expectOk := false,
      env := [.le (.add x (c 2)) y], proof := .leSuccToLt (.given 0) },
    { name := "le_succ_to_lt_err_flipped", expectOk := false,
      env := [.le (.add (c 1) x) y], proof := .leSuccToLt (.given 0) },
    { name := "le_succ_to_lt_err_not_add", expectOk := false,
      env := [.le x y], proof := .leSuccToLt (.given 0) },

    -- 12. ltToLe
    { name := "lt_to_le_ok", expectOk := true,
      env := [.lt x y], proof := .ltToLe (.given 0) },
    { name := "lt_to_le_err_le", expectOk := false,
      env := [.le x y], proof := .ltToLe (.given 0) },

    -- 13. ltToNe
    { name := "lt_to_ne_ok", expectOk := true,
      env := [.lt x y], proof := .ltToNe (.given 0) },
    { name := "lt_to_ne_err_le", expectOk := false,
      env := [.le x y], proof := .ltToNe (.given 0) },

    -- 14. neSym
    { name := "ne_sym_ok", expectOk := true,
      env := [.ne x y], proof := .neSym (.given 0) },
    { name := "ne_sym_err_eq", expectOk := false,
      env := [.eq x y], proof := .neSym (.given 0) },

    -- 15. transLe
    { name := "trans_le_ok", expectOk := true,
      env := [.le x y, .le y z], proof := .transLe (.given 0) (.given 1) },
    { name := "trans_le_err_mismatch", expectOk := false,
      env := [.le x y, .le w z], proof := .transLe (.given 0) (.given 1) },
    { name := "trans_le_err_lt", expectOk := false,
      env := [.lt x y, .le y z], proof := .transLe (.given 0) (.given 1) },

    -- 16. transLtLe
    { name := "trans_lt_le_ok", expectOk := true,
      env := [.lt x y, .le y z], proof := .transLtLe (.given 0) (.given 1) },
    { name := "trans_lt_le_err_mismatch", expectOk := false,
      env := [.lt x y, .le w z], proof := .transLtLe (.given 0) (.given 1) },
    { name := "trans_lt_le_err_swapped", expectOk := false,
      env := [.le x y, .lt y z], proof := .transLtLe (.given 0) (.given 1) },

    -- 17. transLeLt
    { name := "trans_le_lt_ok", expectOk := true,
      env := [.le x y, .lt y z], proof := .transLeLt (.given 0) (.given 1) },
    { name := "trans_le_lt_err_mismatch", expectOk := false,
      env := [.le x y, .lt w z], proof := .transLeLt (.given 0) (.given 1) },
    { name := "trans_le_lt_err_swapped", expectOk := false,
      env := [.lt x y, .le y z], proof := .transLeLt (.given 0) (.given 1) },

    -- 18. addLe
    { name := "add_le_ok", expectOk := true,
      env := [.le x y, .le z w], proof := .addLe (.given 0) (.given 1) },
    { name := "add_le_err_lt", expectOk := false,
      env := [.lt x y, .le z w], proof := .addLe (.given 0) (.given 1) },

    -- 19. mulConstLe
    { name := "mul_const_le_ok_pos", expectOk := true,
      env := [.le x y], proof := .mulConstLe 3 (.given 0) },
    { name := "mul_const_le_ok_zero", expectOk := true,
      env := [.le x y], proof := .mulConstLe 0 (.given 0) },
    { name := "mul_const_le_err_neg", expectOk := false,
      env := [.le x y], proof := .mulConstLe (-1) (.given 0) },
    { name := "mul_const_le_err_lt", expectOk := false,
      env := [.lt x y], proof := .mulConstLe 2 (.given 0) },

    -- 20. mulNonNegBounds
    { name := "mul_non_neg_bounds_ok", expectOk := true,
      env := [.le (c 0) x, .le x z, .le (c 0) y, .le y w],
      proof := .mulNonNegBounds (.given 0) (.given 1) (.given 2) (.given 3) },
    { name := "mul_non_neg_bounds_err_lo1", expectOk := false,
      env := [.le (c 1) x, .le x z, .le (c 0) y, .le y w],
      proof := .mulNonNegBounds (.given 0) (.given 1) (.given 2) (.given 3) },
    { name := "mul_non_neg_bounds_err_a_mismatch", expectOk := false,
      env := [.le (c 0) x, .le y z, .le (c 0) y, .le y w],
      proof := .mulNonNegBounds (.given 0) (.given 1) (.given 2) (.given 3) },
    { name := "mul_non_neg_bounds_err_b_mismatch", expectOk := false,
      env := [.le (c 0) x, .le x z, .le (c 0) y, .le z w],
      proof := .mulNonNegBounds (.given 0) (.given 1) (.given 2) (.given 3) },

    -- 21. mulNonNeg
    { name := "mul_non_neg_ok", expectOk := true,
      env := [.le (c 0) x, .le (c 0) y],
      proof := .mulNonNeg (.given 0) (.given 1) },
    { name := "mul_non_neg_err_lo1", expectOk := false,
      env := [.le (c 1) x, .le (c 0) y],
      proof := .mulNonNeg (.given 0) (.given 1) },
    { name := "mul_non_neg_err_not_const", expectOk := false,
      env := [.le z x, .le (c 0) y],
      proof := .mulNonNeg (.given 0) (.given 1) },

    -- 22. linearNorm
    { name := "linear_norm_ok_comm_assoc", expectOk := true,
      env := [],
      proof := .linearNorm (.add (.add x y) (c 3)) (.add (c 3) (.add y x)) },
    { name := "linear_norm_ok_cancel", expectOk := true,
      env := [],
      proof := .linearNorm (.sub (.add (.mul (c 2) x) y) (.add x y)) x },
    { name := "linear_norm_ok_dist_right", expectOk := true,
      env := [],
      proof := .linearNorm (.mul (.add x (c 1)) (c 3)) (.add (.mul (c 3) x) (c 3)) },
    { name := "linear_norm_ok_zero_mul", expectOk := true,
      env := [],
      proof := .linearNorm (.mul (.sub x x) y) (c 0) },
    { name := "linear_norm_ok_const_expr_mul", expectOk := true,
      env := [],
      proof := .linearNorm (.mul (.add (c 1) (c 2)) (.sub x (c 1))) (.sub (.mul (c 3) x) (c 3)) },
    { name := "linear_norm_ok_opaque_atoms", expectOk := true,
      env := [],
      proof := .linearNorm
        (.add (.app 0 [x]) (.add (.tdiv y z) (.app 0 [x])))
        (.add (.mul (c 2) (.app 0 [x])) (.tdiv y z)) },
    { name := "linear_norm_err_diff_const", expectOk := false,
      env := [],
      proof := .linearNorm (.add x (c 1)) (.add x (c 2)) },
    { name := "linear_norm_err_diff_coeff", expectOk := false,
      env := [],
      proof := .linearNorm (.mul (c 2) x) (.mul (c 3) x) },
    { name := "linear_norm_err_nonlinear_comm", expectOk := false,
      env := [],
      proof := .linearNorm (.mul x y) (.mul y x) },

    -- 23. tdivShrink
    { name := "tdiv_shrink_ok", expectOk := true,
      env := [.le (c 1) x, .le (c 2) y],
      proof := .tdivShrink (.given 0) (.given 1) },
    { name := "tdiv_shrink_err_lo0", expectOk := false,
      env := [.le (c 0) x, .le (c 2) y],
      proof := .tdivShrink (.given 0) (.given 1) },
    { name := "tdiv_shrink_err_div1", expectOk := false,
      env := [.le (c 1) x, .le (c 1) y],
      proof := .tdivShrink (.given 0) (.given 1) },

    -- 24. tdivNonNeg
    { name := "tdiv_non_neg_ok", expectOk := true,
      env := [.le (c 0) x, .le (c 1) y],
      proof := .tdivNonNeg (.given 0) (.given 1) },
    { name := "tdiv_non_neg_err_div0", expectOk := false,
      env := [.le (c 0) x, .le (c 0) y],
      proof := .tdivNonNeg (.given 0) (.given 1) },
    { name := "tdiv_non_neg_err_neg", expectOk := false,
      env := [.le (c (-1)) x, .le (c 1) y],
      proof := .tdivNonNeg (.given 0) (.given 1) },

    -- 25. contradictionLt
    { name := "contradiction_lt_ok", expectOk := true,
      env := [.lt x x],
      proof := .contradictionLt (.given 0) (.eq (c 0) (c 1)) },
    { name := "contradiction_lt_err_distinct", expectOk := false,
      env := [.lt x y],
      proof := .contradictionLt (.given 0) (.eq (c 0) (c 1)) },
    { name := "contradiction_lt_err_le", expectOk := false,
      env := [.le x x],
      proof := .contradictionLt (.given 0) (.eq (c 0) (c 1)) },

    -- 26. contradictionEqNe
    { name := "contradiction_eq_ne_ok", expectOk := true,
      env := [.eq x y, .ne x y],
      proof := .contradictionEqNe (.given 0) (.given 1) (.lt (c 1) (c 0)) },
    { name := "contradiction_eq_ne_err_flipped", expectOk := false,
      env := [.eq x y, .ne y x],
      proof := .contradictionEqNe (.given 0) (.given 1) (.lt (c 1) (c 0)) },
    { name := "contradiction_eq_ne_err_wrong_kind", expectOk := false,
      env := [.le x y, .ne x y],
      proof := .contradictionEqNe (.given 0) (.given 1) (.lt (c 1) (c 0)) },

    -- 27. contradictionBool
    { name := "contradiction_bool_ok", expectOk := true,
      env := [.boolTrue (.app 0 [x]), .boolFalse (.app 0 [x])],
      proof := .contradictionBool (.given 0) (.given 1) (.eq x y) },
    { name := "contradiction_bool_err_mismatch", expectOk := false,
      env := [.boolTrue x, .boolFalse y],
      proof := .contradictionBool (.given 0) (.given 1) (.eq x y) },
    { name := "contradiction_bool_err_swapped", expectOk := false,
      env := [.boolFalse x, .boolTrue x],
      proof := .contradictionBool (.given 0) (.given 1) (.eq x y) },

    -- 28. leNeToLt
    { name := "le_ne_to_lt_ok", expectOk := true,
      env := [.le x y, .ne x y],
      proof := .leNeToLt (.given 0) (.given 1) },
    { name := "le_ne_to_lt_err_mismatch", expectOk := false,
      env := [.le x y, .ne x z],
      proof := .leNeToLt (.given 0) (.given 1) },
    { name := "le_ne_to_lt_err_flipped_ne", expectOk := false,
      env := [.le x y, .ne y x],
      proof := .leNeToLt (.given 0) (.given 1) },
    { name := "le_ne_to_lt_err_wrong_kind", expectOk := false,
      env := [.lt x y, .ne x y],
      proof := .leNeToLt (.given 0) (.given 1) },

    -- 29. Multi-step composite certificates
    { name := "composite_strict_ne_via_trans", expectOk := true,
      env := [.lt x y, .le y z],
      proof := .neSym (.ltToNe (.transLtLe (.given 0) (.given 1))) },
    { name := "composite_binary_search_shrink", expectOk := true,
      -- From x < y, derive tdiv (y - x) 2 < y - x:
      --   x + 1 <= y  (ltToLeSucc)
      --   (-x) <= (-x)  (eqToLe (refl))
      --   (x + 1) + (-1 * x) <= y + (-1 * x)  (addLe)
      --   linearNorm ((x + 1) + (-1 * x)) 1  + subst -> 1 <= y + (-1 * x)
      --   linearNorm (y + (-1 * x)) (y - x)  + subst -> 1 <= y - x
      --   tdivShrink with constLe 2 2 -> tdiv (y - x) 2 < y - x
      env := [.lt x y],
      proof :=
        let negX := Term.mul (c (-1)) x
        let pStep1 := Proof.addLe (.ltToLeSucc (.given 0)) (.eqToLe (.refl negX))
        let pStep2 := Proof.subst (.linearNorm (.add (.add x (c 1)) negX) (c 1)) pStep1
        let pStep3 := Proof.subst (.linearNorm (.add y negX) (.sub y x)) pStep2
        .tdivShrink pStep3 (.constLe 2 2) },
    { name := "composite_cong_bool_contradiction", expectOk := true,
      -- From x = y, true (f x), false (f y), derive 0 = 1
      env := [.eq x y, .boolTrue (.app 0 [x]), .boolFalse (.app 0 [y])],
      proof :=
        let pEqF := Proof.cong 0 [.given 0]
        let pTrueFY := Proof.subst pEqF (.given 1)
        .contradictionBool pTrueFY (.given 2) (.eq (c 0) (c 1)) },
    { name := "composite_cycle_contradiction", expectOk := true,
      -- From x < y and y < x, derive x < x and conclude false (const 1)
      env := [.lt x y, .lt y x],
      proof :=
        let pLtSelf := Proof.transLtLe (.given 0) (.ltToLe (.given 1))
        .contradictionLt pLtSelf (.boolFalse (c 1)) },
    { name := "composite_mul_nonneg_constant_fold", expectOk := true,
      -- From 0 <= x, x <= 10, 0 <= y, y <= 20, derive x * y <= 200
      env := [.le (c 0) x, .le x (c 10), .le (c 0) y, .le y (c 20)],
      proof :=
        let pBound := Proof.mulNonNegBounds (.given 0) (.given 1) (.given 2) (.given 3)
        .subst (.linearNorm (.mul (c 10) (c 20)) (c 200)) pBound } ]

def header : List String :=
  [ "# Lean-generated verification certificate test vectors for cli/tests/vectors/lean.rs.",
    "# Regenerate: cd formal && lake env lean --run CertVectors.lean",
    "#",
    "# Line format (5 TAB-separated columns; lines starting with # are comments):",
    "#   id<TAB>name<TAB>verdict<TAB>env<TAB>proof",
    "#",
    "# Columns:",
    "#   id      : sequential non-negative integer",
    "#   name    : unique snake_case test case name",
    "#   verdict : 'OK <fact>' if check env proof = some <fact>, or 'ERR' if none",
    "#   env     : '(<fact> ...)' list of assumed facts",
    "#   proof   : '<proof>' certificate tree",
    "#",
    "# S-expression grammar (tokens are '(', ')', identifiers, signed ints):",
    "#   <term>  ::= (c <int>) | (v <nat>)",
    "#             | (add <term> <term>) | (sub <term> <term>)",
    "#             | (mul <term> <term>) | (tdiv <term> <term>)",
    "#             | (app <nat> <term>...)",
    "#   <fact>  ::= (eq <term> <term>) | (ne <term> <term>)",
    "#             | (le <term> <term>) | (lt <term> <term>)",
    "#             | (true <term>) | (false <term>)",
    "#   <proof> ::= (given <nat>) | (refl <term>) | (sym <proof>)",
    "#             | (trans_eq <proof> <proof>) | (cong <nat> <proof>...)",
    "#             | (subst <proof> <proof>) | (const_le <int> <int>) | (const_ne <int> <int>)",
    "#             | (eq_to_le <proof>) | (lt_to_le_succ <proof>) | (le_succ_to_lt <proof>)",
    "#             | (lt_to_le <proof>) | (lt_to_ne <proof>) | (ne_sym <proof>)",
    "#             | (trans_le <proof> <proof>) | (trans_lt_le <proof> <proof>) | (trans_le_lt <proof> <proof>)",
    "#             | (add_le <proof> <proof>) | (mul_const_le <int> <proof>)",
    "#             | (mul_non_neg_bounds <proof> <proof> <proof> <proof>)",
    "#             | (mul_non_neg <proof> <proof>) | (linear_norm <term> <term>)",
    "#             | (tdiv_shrink <proof> <proof>) | (tdiv_non_neg <proof> <proof>)",
    "#             | (contradiction_lt <proof> <fact>)",
    "#             | (contradiction_eq_ne <proof> <proof> <fact>)",
    "#             | (contradiction_bool <proof> <proof> <fact>)",
    "#             | (le_ne_to_lt <proof> <proof>)" ]

def renderCase (id : Nat) (tc : Case) : IO String := do
  let res := check tc.env tc.proof
  match res, tc.expectOk with
  | some f, true =>
      pure <| String.intercalate "\t"
        [toString id, tc.name, "OK " ++ renderFact f, renderEnv tc.env, renderProof tc.proof]
  | none, false =>
      pure <| String.intercalate "\t"
        [toString id, tc.name, "ERR", renderEnv tc.env, renderProof tc.proof]
  | none, true =>
      throw <| IO.userError s!"case '{tc.name}' expected OK but check returned none"
  | some f, false =>
      throw <| IO.userError s!"case '{tc.name}' expected ERR but check returned some {renderFact f}"

def main : IO Unit := do
  let mut rows : List String := []
  let mut id : Nat := 0
  let mut okCount : Nat := 0
  let mut errCount : Nat := 0
  for tc in cases do
    let row ← renderCase id tc
    rows := rows ++ [row]
    if tc.expectOk then okCount := okCount + 1 else errCount := errCount + 1
    id := id + 1
  let lines := header ++ rows
  IO.FS.createDirAll "vectors"
  IO.FS.writeFile "vectors/cert.txt" (String.intercalate "\n" lines ++ "\n")
  IO.println s!"wrote {rows.length} cert vectors ({okCount} OK, {errCount} ERR)"

end BuriCertVectors

def main : IO Unit := BuriCertVectors.main
