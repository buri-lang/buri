/-!
# Verification certificate checker

A tiny, self-contained kernel for checking arithmetic, congruence, and boolean
verification certificates, mirrored 1-to-1 by `crates/verify/src/cert.rs`.

The kernel checks a tree of 28 elementary proof rules (`Proof`) against a list
of assumed facts (`env : List Fact`) and returns `some f` when the proof
establishes `f` (or `none` when any side condition fails).

## Semantics

Every `Term` evaluates to an unbounded mathematical `Int` under a variable
assignment `v : Nat → Int` and an uninterpreted-function interpretation
`fns : Nat → List Int → Int`, with `tdiv` interpreted as truncating-toward-zero
division (`Int.tdiv`).

Boolean facts `boolTrue t` and `boolFalse t` are interpreted as `t.eval v fns ≠ 0`
and `t.eval v fns = 0` respectively. Using a single `Int` value domain means
`subst` and `cong` apply uniformly to both integer and boolean facts under a
single `fns` interpretation.

## Headline theorems

* `linearEq_sound` — if the canonical affine normalizer `Term.normLinear`
  equates two terms, they evaluate to the same integer under every environment.
* `check_sound` — if `check env p = some f`, then under every `(v, fns)` that
  satisfies all facts in `env`, `f` holds.
-/

namespace Buri.Verify

/-! ## Syntax -/

/-- A verification term: unbounded integer arithmetic, truncating division,
and uninterpreted function applications. -/
inductive Term where
  | const (n : Int)
  | var (id : Nat)
  | add (a b : Term)
  | sub (a b : Term)
  | mul (a b : Term)
  | tdiv (a b : Term)
  | app (fnId : Nat) (args : List Term)
  deriving Repr

/-- Custom induction principle for the nested inductive `Term`. -/
@[elab_as_elim]
theorem Term.ind' {motive : Term → Prop}
    (const : ∀ n, motive (.const n))
    (var : ∀ id, motive (.var id))
    (add : ∀ a b, motive a → motive b → motive (.add a b))
    (sub : ∀ a b, motive a → motive b → motive (.sub a b))
    (mul : ∀ a b, motive a → motive b → motive (.mul a b))
    (tdiv : ∀ a b, motive a → motive b → motive (.tdiv a b))
    (app : ∀ fnId args, (∀ a ∈ args, motive a) → motive (.app fnId args))
    : ∀ t, motive t :=
  fun t =>
    Term.rec (motive_1 := motive) (motive_2 := fun ts => ∀ a ∈ ts, motive a)
      const var add sub mul tdiv app
      (fun _ h => absurd h List.not_mem_nil)
      (fun _ _ ihHd ihTl a ha => by
        rcases List.mem_cons.mp ha with rfl | h'
        · exact ihHd
        · exact ihTl a h')
      t

/-- Atomic verification facts. -/
inductive Fact where
  | eq (a b : Term)
  | ne (a b : Term)
  | le (a b : Term)
  | lt (a b : Term)
  | boolTrue (t : Term)
  | boolFalse (t : Term)
  deriving Repr

/-- Proof certificates checked by `check` (28 rules). -/
inductive Proof where
  | given (idx : Nat)
  | refl (t : Term)
  | sym (p : Proof)
  | transEq (p1 p2 : Proof)
  | cong (fnId : Nat) (args : List Proof)
  | subst (eq target : Proof)
  | constLe (a b : Int)
  | constNe (a b : Int)
  | eqToLe (p : Proof)
  | ltToLeSucc (p : Proof)
  | leSuccToLt (p : Proof)
  | ltToLe (p : Proof)
  | ltToNe (p : Proof)
  | neSym (p : Proof)
  | transLe (p1 p2 : Proof)
  | transLtLe (p1 p2 : Proof)
  | transLeLt (p1 p2 : Proof)
  | addLe (p1 p2 : Proof)
  | mulConstLe (k : Int) (p : Proof)
  | mulNonNegBounds (aLo aHi bLo bHi : Proof)
  | mulNonNeg (aLo bLo : Proof)
  | linearNorm (a b : Term)
  | tdivShrink (aPos bGe2 : Proof)
  | tdivNonNeg (aNn bPos : Proof)
  | contradictionLt (p : Proof) (goal : Fact)
  | contradictionEqNe (pEq pNe : Proof) (goal : Fact)
  | contradictionBool (pT pF : Proof) (goal : Fact)
  | leNeToLt (pLe pNe : Proof)
  deriving Repr

/-- Custom induction principle for the nested inductive `Proof`. -/
@[elab_as_elim]
theorem Proof.ind' {motive : Proof → Prop}
    (given : ∀ idx, motive (.given idx))
    (refl : ∀ t, motive (.refl t))
    (sym : ∀ p, motive p → motive (.sym p))
    (transEq : ∀ p1 p2, motive p1 → motive p2 → motive (.transEq p1 p2))
    (cong : ∀ fnId args, (∀ p ∈ args, motive p) → motive (.cong fnId args))
    (subst : ∀ eq target, motive eq → motive target → motive (.subst eq target))
    (constLe : ∀ a b, motive (.constLe a b))
    (constNe : ∀ a b, motive (.constNe a b))
    (eqToLe : ∀ p, motive p → motive (.eqToLe p))
    (ltToLeSucc : ∀ p, motive p → motive (.ltToLeSucc p))
    (leSuccToLt : ∀ p, motive p → motive (.leSuccToLt p))
    (ltToLe : ∀ p, motive p → motive (.ltToLe p))
    (ltToNe : ∀ p, motive p → motive (.ltToNe p))
    (neSym : ∀ p, motive p → motive (.neSym p))
    (transLe : ∀ p1 p2, motive p1 → motive p2 → motive (.transLe p1 p2))
    (transLtLe : ∀ p1 p2, motive p1 → motive p2 → motive (.transLtLe p1 p2))
    (transLeLt : ∀ p1 p2, motive p1 → motive p2 → motive (.transLeLt p1 p2))
    (addLe : ∀ p1 p2, motive p1 → motive p2 → motive (.addLe p1 p2))
    (mulConstLe : ∀ k p, motive p → motive (.mulConstLe k p))
    (mulNonNegBounds : ∀ aLo aHi bLo bHi,
      motive aLo → motive aHi → motive bLo → motive bHi →
      motive (.mulNonNegBounds aLo aHi bLo bHi))
    (mulNonNeg : ∀ aLo bLo, motive aLo → motive bLo → motive (.mulNonNeg aLo bLo))
    (linearNorm : ∀ a b, motive (.linearNorm a b))
    (tdivShrink : ∀ aPos bGe2, motive aPos → motive bGe2 → motive (.tdivShrink aPos bGe2))
    (tdivNonNeg : ∀ aNn bPos, motive aNn → motive bPos → motive (.tdivNonNeg aNn bPos))
    (contradictionLt : ∀ p goal, motive p → motive (.contradictionLt p goal))
    (contradictionEqNe : ∀ pEq pNe goal, motive pEq → motive pNe → motive (.contradictionEqNe pEq pNe goal))
    (contradictionBool : ∀ pT pF goal, motive pT → motive pF → motive (.contradictionBool pT pF goal))
    (leNeToLt : ∀ pLe pNe, motive pLe → motive pNe → motive (.leNeToLt pLe pNe))
    : ∀ p, motive p :=
  fun p =>
    Proof.rec (motive_1 := motive) (motive_2 := fun ps => ∀ q ∈ ps, motive q)
      given refl sym transEq cong subst constLe constNe eqToLe ltToLeSucc leSuccToLt
      ltToLe ltToNe neSym transLe transLtLe transLeLt addLe mulConstLe mulNonNegBounds
      mulNonNeg linearNorm tdivShrink tdivNonNeg contradictionLt contradictionEqNe
      contradictionBool leNeToLt
      (fun _ h => absurd h List.not_mem_nil)
      (fun _ _ ihHd ihTl q hq => by
        rcases List.mem_cons.mp hq with rfl | h'
        · exact ihHd
        · exact ihTl q h')
      p

/-! ## Decidable equality and ordering on `Term` and `Fact` -/

mutual

def Term.beq : Term → Term → Bool
  | .const a, .const b => a == b
  | .var a, .var b => a == b
  | .add a1 a2, .add b1 b2 => Term.beq a1 b1 && Term.beq a2 b2
  | .sub a1 a2, .sub b1 b2 => Term.beq a1 b1 && Term.beq a2 b2
  | .mul a1 a2, .mul b1 b2 => Term.beq a1 b1 && Term.beq a2 b2
  | .tdiv a1 a2, .tdiv b1 b2 => Term.beq a1 b1 && Term.beq a2 b2
  | .app f1 args1, .app f2 args2 => f1 == f2 && Term.beqList args1 args2
  | _, _ => false

def Term.beqList : List Term → List Term → Bool
  | [], [] => true
  | a :: as, b :: bs => Term.beq a b && Term.beqList as bs
  | _, _ => false

end

private theorem Term.beqList_iff (ts : List Term)
    (ih : ∀ t ∈ ts, ∀ t', Term.beq t t' = true ↔ t = t') :
    ∀ ts', Term.beqList ts ts' = true ↔ ts = ts' := by
  induction ts with
  | nil => intro ts'; cases ts' <;> simp [Term.beqList]
  | cons t ts ihs =>
    intro ts'
    cases ts' with
    | nil => simp [Term.beqList]
    | cons t' ts'' =>
      simp only [Term.beqList, Bool.and_eq_true, ih t (by simp) t',
        ihs (fun q hq => ih q (by simp [hq])) ts'', List.cons.injEq]

theorem Term.beq_iff : ∀ (a b : Term), Term.beq a b = true ↔ a = b := by
  intro a
  induction a using Term.ind' with
  | const n => intro b; cases b <;> simp [Term.beq]
  | var id => intro b; cases b <;> simp [Term.beq]
  | add x y ihx ihy => intro b; cases b <;> simp [Term.beq, ihx, ihy]
  | sub x y ihx ihy => intro b; cases b <;> simp [Term.beq, ihx, ihy]
  | mul x y ihx ihy => intro b; cases b <;> simp [Term.beq, ihx, ihy]
  | tdiv x y ihx ihy => intro b; cases b <;> simp [Term.beq, ihx, ihy]
  | app fnId args ih => intro b; cases b <;> simp [Term.beq, Term.beqList_iff args ih]

instance : BEq Term := ⟨Term.beq⟩

instance : DecidableEq Term := fun a b => decidable_of_iff _ (Term.beq_iff a b)

def Fact.beq : Fact → Fact → Bool
  | .eq a1 b1, .eq a2 b2 => Term.beq a1 a2 && Term.beq b1 b2
  | .ne a1 b1, .ne a2 b2 => Term.beq a1 a2 && Term.beq b1 b2
  | .le a1 b1, .le a2 b2 => Term.beq a1 a2 && Term.beq b1 b2
  | .lt a1 b1, .lt a2 b2 => Term.beq a1 a2 && Term.beq b1 b2
  | .boolTrue t1, .boolTrue t2 => Term.beq t1 t2
  | .boolFalse t1, .boolFalse t2 => Term.beq t1 t2
  | _, _ => false

theorem Fact.beq_iff (a b : Fact) : Fact.beq a b = true ↔ a = b := by
  cases a <;> cases b <;> simp [Fact.beq, Term.beq_iff]

instance : BEq Fact := ⟨Fact.beq⟩

instance : DecidableEq Fact := fun a b => decidable_of_iff _ (Fact.beq_iff a b)

/-- Constructor tag for lexicographic `Term.cmp` (matches Rust's derived `Ord`
when enum variants are declared in the same order). -/
def Term.tag : Term → Nat
  | .const _ => 0
  | .var _ => 1
  | .add _ _ => 2
  | .sub _ _ => 3
  | .mul _ _ => 4
  | .tdiv _ _ => 5
  | .app _ _ => 6

mutual

/-- Total structural lexicographic ordering on `Term`. -/
def Term.cmp : Term → Term → Ordering
  | .const a, .const b => compare a b
  | .var a, .var b => compare a b
  | .add a1 a2, .add b1 b2 =>
      match Term.cmp a1 b1 with
      | .eq => Term.cmp a2 b2
      | ord => ord
  | .sub a1 a2, .sub b1 b2 =>
      match Term.cmp a1 b1 with
      | .eq => Term.cmp a2 b2
      | ord => ord
  | .mul a1 a2, .mul b1 b2 =>
      match Term.cmp a1 b1 with
      | .eq => Term.cmp a2 b2
      | ord => ord
  | .tdiv a1 a2, .tdiv b1 b2 =>
      match Term.cmp a1 b1 with
      | .eq => Term.cmp a2 b2
      | ord => ord
  | .app f1 args1, .app f2 args2 =>
      match compare f1 f2 with
      | .eq => Term.cmpList args1 args2
      | ord => ord
  | a, b => compare a.tag b.tag

def Term.cmpList : List Term → List Term → Ordering
  | [], [] => .eq
  | [], _ :: _ => .lt
  | _ :: _, [] => .gt
  | a :: as, b :: bs =>
      match Term.cmp a b with
      | .eq => Term.cmpList as bs
      | ord => ord

end

private theorem compare_int_eq_iff (a b : Int) : compare a b = .eq ↔ a = b := by
  simp only [compare, compareOfLessAndEq]
  split
  · constructor
    · intro h; cases h
    · intro h; omega
  · split
    · rename_i h; simp [h]
    · rename_i h1 h2
      constructor
      · intro h; cases h
      · intro h; exact absurd h h2

private theorem compare_nat_eq_iff (a b : Nat) : compare a b = .eq ↔ a = b := by
  simp only [compare, compareOfLessAndEq]
  split
  · constructor
    · intro h; cases h
    · intro h; omega
  · split
    · rename_i h; simp [h]
    · rename_i h1 h2
      constructor
      · intro h; cases h
      · intro h; exact absurd h h2

private theorem Term.cmpList_eq_iff (ts : List Term)
    (ih : ∀ t ∈ ts, ∀ t', Term.cmp t t' = .eq ↔ t = t') :
    ∀ ts', Term.cmpList ts ts' = .eq ↔ ts = ts' := by
  induction ts with
  | nil =>
    intro ts'
    cases ts' <;> simp [Term.cmpList]
  | cons t ts ihs =>
    intro ts'
    cases ts' with
    | nil => simp [Term.cmpList]
    | cons t' ts'' =>
      simp only [Term.cmpList, List.cons.injEq]
      cases h : Term.cmp t t' with
      | lt =>
        have hne : t ≠ t' := fun heq => by
          have := (ih t (by simp) t').mpr heq
          rw [h] at this; cases this
        simp [hne]
      | gt =>
        have hne : t ≠ t' := fun heq => by
          have := (ih t (by simp) t').mpr heq
          rw [h] at this; cases this
        simp [hne]
      | eq =>
        have heq : t = t' := (ih t (by simp) t').mp h
        simp [heq, ihs (fun q hq => ih q (by simp [hq])) ts'']

private theorem cmp_pair_eq_iff {a1 a2 b1 b2 : Term}
    (ih1 : Term.cmp a1 b1 = .eq ↔ a1 = b1)
    (ih2 : Term.cmp a2 b2 = .eq ↔ a2 = b2) :
    (match Term.cmp a1 b1 with | .eq => Term.cmp a2 b2 | ord => ord) = .eq ↔
      a1 = b1 ∧ a2 = b2 := by
  cases h : Term.cmp a1 b1 with
  | lt =>
    have hne : a1 ≠ b1 := fun heq => by rw [ih1.mpr heq] at h; cases h
    simp [hne]
  | gt =>
    have hne : a1 ≠ b1 := fun heq => by rw [ih1.mpr heq] at h; cases h
    simp [hne]
  | eq =>
    have heq : a1 = b1 := ih1.mp h
    simp [heq, ih2]

theorem Term.cmp_eq_iff : ∀ (a b : Term), Term.cmp a b = .eq ↔ a = b := by
  intro a
  induction a using Term.ind' with
  | const n =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
  | var id =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
  | add x y ihx ihy =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
    exact cmp_pair_eq_iff (ihx _) (ihy _)
  | sub x y ihx ihy =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
    exact cmp_pair_eq_iff (ihx _) (ihy _)
  | mul x y ihx ihy =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
    exact cmp_pair_eq_iff (ihx _) (ihy _)
  | tdiv x y ihx ihy =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
    exact cmp_pair_eq_iff (ihx _) (ihy _)
  | app fnId args ih =>
    intro b; cases b <;> simp [Term.cmp, Term.tag]
    rename_i fnId' args'
    cases h : compare fnId fnId' with
    | lt =>
      have hne : fnId ≠ fnId' := fun heq => by
        rw [(compare_nat_eq_iff fnId fnId').mpr heq] at h; cases h
      simp [hne]
    | gt =>
      have hne : fnId ≠ fnId' := fun heq => by
        rw [(compare_nat_eq_iff fnId fnId').mpr heq] at h; cases h
      simp [hne]
    | eq =>
      have heq : fnId = fnId' := (compare_nat_eq_iff fnId fnId').mp h
      simp [heq, Term.cmpList_eq_iff args ih args']

/-! ## Semantics -/

mutual

/-- Evaluate a `Term` in `(v, fns)`. `tdiv` uses truncating-toward-zero division
(`Int.tdiv`). -/
def Term.eval (v : Nat → Int) (fns : Nat → List Int → Int) : Term → Int
  | .const n => n
  | .var id => v id
  | .add a b => a.eval v fns + b.eval v fns
  | .sub a b => a.eval v fns - b.eval v fns
  | .mul a b => a.eval v fns * b.eval v fns
  | .tdiv a b => Int.tdiv (a.eval v fns) (b.eval v fns)
  | .app fnId args => fns fnId (Term.evalList v fns args)

def Term.evalList (v : Nat → Int) (fns : Nat → List Int → Int) : List Term → List Int
  | [] => []
  | t :: ts => t.eval v fns :: Term.evalList v fns ts

end

/-- Truth of a `Fact` in `(v, fns)`. Booleans are modeled as `≠ 0` (true) and
`= 0` (false). -/
def Fact.holds (v : Nat → Int) (fns : Nat → List Int → Int) : Fact → Prop
  | .eq a b => a.eval v fns = b.eval v fns
  | .ne a b => a.eval v fns ≠ b.eval v fns
  | .le a b => a.eval v fns ≤ b.eval v fns
  | .lt a b => a.eval v fns < b.eval v fns
  | .boolTrue t => t.eval v fns ≠ 0
  | .boolFalse t => t.eval v fns = 0

/-! ## Structural term substitution -/

mutual

/-- Top-down structural replacement of every occurrence of `lhs` with `rhs`. -/
def Term.substTerm : Term → Term → Term → Term
  | .const n, lhs, rhs => if Term.beq (.const n) lhs then rhs else .const n
  | .var id, lhs, rhs => if Term.beq (.var id) lhs then rhs else .var id
  | .add a b, lhs, rhs =>
      if Term.beq (.add a b) lhs then rhs
      else .add (Term.substTerm a lhs rhs) (Term.substTerm b lhs rhs)
  | .sub a b, lhs, rhs =>
      if Term.beq (.sub a b) lhs then rhs
      else .sub (Term.substTerm a lhs rhs) (Term.substTerm b lhs rhs)
  | .mul a b, lhs, rhs =>
      if Term.beq (.mul a b) lhs then rhs
      else .mul (Term.substTerm a lhs rhs) (Term.substTerm b lhs rhs)
  | .tdiv a b, lhs, rhs =>
      if Term.beq (.tdiv a b) lhs then rhs
      else .tdiv (Term.substTerm a lhs rhs) (Term.substTerm b lhs rhs)
  | .app fnId args, lhs, rhs =>
      if Term.beq (.app fnId args) lhs then rhs
      else .app fnId (Term.substTermList args lhs rhs)

def Term.substTermList : List Term → Term → Term → List Term
  | [], _, _ => []
  | t :: ts, lhs, rhs => Term.substTerm t lhs rhs :: Term.substTermList ts lhs rhs

end

def Fact.substTerm : Fact → Term → Term → Fact
  | .eq a b, lhs, rhs => .eq (a.substTerm lhs rhs) (b.substTerm lhs rhs)
  | .ne a b, lhs, rhs => .ne (a.substTerm lhs rhs) (b.substTerm lhs rhs)
  | .le a b, lhs, rhs => .le (a.substTerm lhs rhs) (b.substTerm lhs rhs)
  | .lt a b, lhs, rhs => .lt (a.substTerm lhs rhs) (b.substTerm lhs rhs)
  | .boolTrue t, lhs, rhs => .boolTrue (t.substTerm lhs rhs)
  | .boolFalse t, lhs, rhs => .boolFalse (t.substTerm lhs rhs)

private theorem Term.substTermList_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (lhs rhs : Term) (ts : List Term)
    (ih : ∀ t ∈ ts, (t.substTerm lhs rhs).eval v fns = t.eval v fns) :
    Term.evalList v fns (Term.substTermList ts lhs rhs) = Term.evalList v fns ts := by
  induction ts with
  | nil => rfl
  | cons t ts ihs =>
    simp only [Term.substTermList, Term.evalList]
    rw [ih t (by simp), ihs (fun q hq => ih q (by simp [hq]))]

theorem Term.substTerm_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (lhs rhs : Term) (heq : lhs.eval v fns = rhs.eval v fns) :
    ∀ t : Term, (t.substTerm lhs rhs).eval v fns = t.eval v fns := by
  intro t
  induction t using Term.ind' with
  | const n =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · rfl
  | var id =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · rfl
  | add a b iha ihb =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · simp only [Term.eval, iha, ihb]
  | sub a b iha ihb =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · simp only [Term.eval, iha, ihb]
  | mul a b iha ihb =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · simp only [Term.eval, iha, ihb]
  | tdiv a b iha ihb =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · simp only [Term.eval, iha, ihb]
  | app fnId args ih =>
    simp only [Term.substTerm]
    split
    · rename_i h; rw [(Term.beq_iff _ _).mp h, heq]
    · simp only [Term.eval, Term.substTermList_eval v fns lhs rhs args ih]

theorem Fact.substTerm_holds (v : Nat → Int) (fns : Nat → List Int → Int)
    (lhs rhs : Term) (heq : lhs.eval v fns = rhs.eval v fns) (f : Fact)
    (hf : Fact.holds v fns f) :
    Fact.holds v fns (f.substTerm lhs rhs) := by
  cases f with
  | eq a b =>
    simp only [Fact.substTerm, Fact.holds, Term.substTerm_eval v fns lhs rhs heq]
    exact hf
  | ne a b =>
    simp only [Fact.substTerm, Fact.holds, Term.substTerm_eval v fns lhs rhs heq]
    exact hf
  | le a b =>
    simp only [Fact.substTerm, Fact.holds, Term.substTerm_eval v fns lhs rhs heq]
    exact hf
  | lt a b =>
    simp only [Fact.substTerm, Fact.holds, Term.substTerm_eval v fns lhs rhs heq]
    exact hf
  | boolTrue t =>
    simp only [Fact.substTerm, Fact.holds, Term.substTerm_eval v fns lhs rhs heq]
    exact hf
  | boolFalse t =>
    simp only [Fact.substTerm, Fact.holds, Term.substTerm_eval v fns lhs rhs heq]
    exact hf

/-! ## Canonical affine normalizer -/

/-- Insert `(t, c)` into a `Term.cmp`-sorted association list, summing
coefficients on duplicate atoms and dropping zero coefficients. -/
def insertLinearTerm (t : Term) (c : Int) : List (Term × Int) → List (Term × Int)
  | [] => if c == 0 then [] else [(t, c)]
  | (t', c') :: rest =>
      match Term.cmp t t' with
      | .lt => if c == 0 then (t', c') :: rest else (t, c) :: (t', c') :: rest
      | .eq =>
          let c'' := c + c'
          if c'' == 0 then rest else (t', c'') :: rest
      | .gt => (t', c') :: insertLinearTerm t c rest

def addLinearTerms : List (Term × Int) → List (Term × Int) → List (Term × Int)
  | xs, [] => xs
  | xs, (t, c) :: ys => addLinearTerms (insertLinearTerm t c xs) ys

def scaleLinearTerms (k : Int) : List (Term × Int) → List (Term × Int)
  | [] => []
  | (t, c) :: rest =>
      let c' := k * c
      if c' == 0 then scaleLinearTerms k rest else (t, c') :: scaleLinearTerms k rest

def addLinear (a b : Int × List (Term × Int)) : Int × List (Term × Int) :=
  (a.1 + b.1, addLinearTerms a.2 b.2)

def scaleLinear (k : Int) (a : Int × List (Term × Int)) : Int × List (Term × Int) :=
  if k == 0 then (0, []) else (k * a.1, scaleLinearTerms k a.2)

/-- Normalize a `Term` into a canonical affine combination `(const, [(atom, coeff), ...])`.
Handles `const`, `add`, `sub`, and `mul` where either side normalizes to a constant
(including `mul (const k) t` and `mul t (const k)`); all other terms are opaque atoms. -/
def Term.normLinear : Term → Int × List (Term × Int)
  | .const n => (n, [])
  | .add a b => addLinear a.normLinear b.normLinear
  | .sub a b => addLinear a.normLinear (scaleLinear (-1) b.normLinear)
  | .mul a b =>
      let na := a.normLinear
      let nb := b.normLinear
      if na.2.isEmpty then scaleLinear na.1 nb
      else if nb.2.isEmpty then scaleLinear nb.1 na
      else (0, [(.mul a b, 1)])
  | t => (0, [(t, 1)])

def linearTermsBeq : List (Term × Int) → List (Term × Int) → Bool
  | [], [] => true
  | (t1, c1) :: xs, (t2, c2) :: ys =>
      Term.beq t1 t2 && c1 == c2 && linearTermsBeq xs ys
  | _, _ => false

/-- Decidable affine equivalence via canonical normal form comparison. -/
def linearEq (a b : Term) : Bool :=
  let na := a.normLinear
  let nb := b.normLinear
  na.1 == nb.1 && linearTermsBeq na.2 nb.2

/-- Semantic value of a list of `(atom, coeff)` pairs. -/
def evalLinearTerms (v : Nat → Int) (fns : Nat → List Int → Int) : List (Term × Int) → Int
  | [] => 0
  | (t, c) :: rest => c * t.eval v fns + evalLinearTerms v fns rest

/-- Semantic value of an affine normal form. -/
def evalLinear (v : Nat → Int) (fns : Nat → List Int → Int) (l : Int × List (Term × Int)) : Int :=
  l.1 + evalLinearTerms v fns l.2

private theorem linearTermsBeq_iff : ∀ (xs ys : List (Term × Int)),
    linearTermsBeq xs ys = true ↔ xs = ys := by
  intro xs
  induction xs with
  | nil => intro ys; cases ys <;> simp [linearTermsBeq]
  | cons p xs ih =>
    rcases p with ⟨t1, c1⟩
    intro ys
    cases ys with
    | nil => simp [linearTermsBeq]
    | cons q ys =>
      rcases q with ⟨t2, c2⟩
      simp [linearTermsBeq, Term.beq_iff, ih]

private theorem insertLinearTerm_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (t : Term) (c : Int) (xs : List (Term × Int)) :
    evalLinearTerms v fns (insertLinearTerm t c xs) =
      c * t.eval v fns + evalLinearTerms v fns xs := by
  induction xs with
  | nil =>
    simp only [insertLinearTerm]
    by_cases hc : c = 0
    · subst hc; simp [evalLinearTerms]
    · simp [hc, evalLinearTerms]
  | cons p rest ih =>
    rcases p with ⟨t', c'⟩
    simp only [insertLinearTerm]
    cases hcmp : Term.cmp t t' with
    | lt =>
      by_cases hc : c = 0
      · subst hc; simp [evalLinearTerms]
      · simp [hc, evalLinearTerms]
    | eq =>
      have ht : t = t' := (Term.cmp_eq_iff t t').mp hcmp
      subst ht
      by_cases hsum : c + c' = 0
      · simp only [hsum, beq_self_eq_true, ↓reduceIte, evalLinearTerms]
        have hmul : (c + c') * t.eval v fns = 0 := by rw [hsum, Int.zero_mul]
        rw [Int.add_mul] at hmul
        omega
      · simp only [beq_iff_eq, hsum, ↓reduceIte, evalLinearTerms, Int.add_mul]
        omega
    | gt =>
      simp only [evalLinearTerms, ih]
      omega

private theorem addLinearTerms_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (xs ys : List (Term × Int)) :
    evalLinearTerms v fns (addLinearTerms xs ys) =
      evalLinearTerms v fns xs + evalLinearTerms v fns ys := by
  induction ys generalizing xs with
  | nil => simp [addLinearTerms, evalLinearTerms]
  | cons p ys ih =>
    rcases p with ⟨t, c⟩
    simp only [addLinearTerms, evalLinearTerms, ih, insertLinearTerm_eval]
    omega

private theorem scaleLinearTerms_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (k : Int) (xs : List (Term × Int)) :
    evalLinearTerms v fns (scaleLinearTerms k xs) =
      k * evalLinearTerms v fns xs := by
  induction xs with
  | nil => simp [scaleLinearTerms, evalLinearTerms]
  | cons p rest ih =>
    rcases p with ⟨t, c⟩
    simp only [scaleLinearTerms, evalLinearTerms]
    by_cases hkc : k * c = 0
    · simp only [hkc, beq_self_eq_true, ↓reduceIte, ih, Int.mul_add]
      have h0 : k * (c * t.eval v fns) = 0 := by rw [← Int.mul_assoc, hkc, Int.zero_mul]
      omega
    · simp only [beq_iff_eq, hkc, ↓reduceIte, evalLinearTerms, ih, Int.mul_add, Int.mul_assoc]

private theorem addLinear_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (a b : Int × List (Term × Int)) :
    evalLinear v fns (addLinear a b) = evalLinear v fns a + evalLinear v fns b := by
  simp only [addLinear, evalLinear, addLinearTerms_eval]
  omega

private theorem scaleLinear_eval (v : Nat → Int) (fns : Nat → List Int → Int)
    (k : Int) (a : Int × List (Term × Int)) :
    evalLinear v fns (scaleLinear k a) = k * evalLinear v fns a := by
  simp only [scaleLinear]
  by_cases hk : k = 0
  · subst hk; simp [evalLinear, evalLinearTerms]
  · simp only [beq_iff_eq, hk, ↓reduceIte, evalLinear, scaleLinearTerms_eval, Int.mul_add]

theorem Term.normLinear_eval (v : Nat → Int) (fns : Nat → List Int → Int) (t : Term) :
    evalLinear v fns t.normLinear = t.eval v fns := by
  induction t using Term.ind' with
  | const n =>
    simp [Term.normLinear, evalLinear, evalLinearTerms, Term.eval]
  | var id =>
    simp [Term.normLinear, evalLinear, evalLinearTerms, Term.eval]
  | add a b iha ihb =>
    simp only [Term.normLinear, addLinear_eval, iha, ihb, Term.eval]
  | sub a b iha ihb =>
    simp only [Term.normLinear, addLinear_eval, scaleLinear_eval, iha, ihb, Term.eval]
    omega
  | mul a b iha ihb =>
    simp only [Term.normLinear]
    split
    · rename_i hna
      have hnil : a.normLinear.2 = [] := List.isEmpty_iff.mp hna
      have ha : a.eval v fns = a.normLinear.1 := by
        rw [← iha, evalLinear, hnil, evalLinearTerms, Int.add_zero]
      rw [scaleLinear_eval, ihb, Term.eval, ha]
    · split
      · rename_i hnb
        have hnil : b.normLinear.2 = [] := List.isEmpty_iff.mp hnb
        have hb : b.eval v fns = b.normLinear.1 := by
          rw [← ihb, evalLinear, hnil, evalLinearTerms, Int.add_zero]
        rw [scaleLinear_eval, iha, Term.eval, hb, Int.mul_comm]
      · simp [evalLinear, evalLinearTerms, Term.eval]
  | tdiv a b _ _ =>
    simp [Term.normLinear, evalLinear, evalLinearTerms, Term.eval]
  | app fnId args _ =>
    simp [Term.normLinear, evalLinear, evalLinearTerms, Term.eval]

theorem linearEq_sound (a b : Term) (h : linearEq a b = true)
    (v : Nat → Int) (fns : Nat → List Int → Int) :
    a.eval v fns = b.eval v fns := by
  simp only [linearEq, Bool.and_eq_true, beq_iff_eq, linearTermsBeq_iff] at h
  have heq : a.normLinear = b.normLinear := Prod.ext h.1 h.2
  rw [← Term.normLinear_eval v fns a, ← Term.normLinear_eval v fns b, heq]

/-! ## Certificate checker -/

mutual

/-- Check a proof certificate against an environment of assumed facts.
Returns `some f` if the certificate validly derives `f`, and `none` otherwise. -/
def check (env : List Fact) : Proof → Option Fact
  | .given idx => env[idx]?
  | .refl t => some (.eq t t)
  | .sym p =>
      match check env p with
      | some (.eq a b) => some (.eq b a)
      | _ => none
  | .transEq p1 p2 =>
      match check env p1, check env p2 with
      | some (.eq a b), some (.eq b' c) =>
          if Term.beq b b' then some (.eq a c) else none
      | _, _ => none
  | .cong fnId args =>
      match checkEqList env args with
      | some (as, bs) => some (.eq (.app fnId as) (.app fnId bs))
      | none => none
  | .subst peq ptarget =>
      match check env peq, check env ptarget with
      | some (.eq lhs rhs), some f => some (f.substTerm lhs rhs)
      | _, _ => none
  | .constLe a b =>
      if a ≤ b then some (.le (.const a) (.const b)) else none
  | .constNe a b =>
      if a != b then some (.ne (.const a) (.const b)) else none
  | .eqToLe p =>
      match check env p with
      | some (.eq a b) => some (.le a b)
      | _ => none
  | .ltToLeSucc p =>
      match check env p with
      | some (.lt a b) => some (.le (.add a (.const 1)) b)
      | _ => none
  | .leSuccToLt p =>
      match check env p with
      | some (.le (.add a (.const c)) b) =>
          if c == 1 then some (.lt a b) else none
      | _ => none
  | .ltToLe p =>
      match check env p with
      | some (.lt a b) => some (.le a b)
      | _ => none
  | .ltToNe p =>
      match check env p with
      | some (.lt a b) => some (.ne a b)
      | _ => none
  | .neSym p =>
      match check env p with
      | some (.ne a b) => some (.ne b a)
      | _ => none
  | .transLe p1 p2 =>
      match check env p1, check env p2 with
      | some (.le a b), some (.le b' c) =>
          if Term.beq b b' then some (.le a c) else none
      | _, _ => none
  | .transLtLe p1 p2 =>
      match check env p1, check env p2 with
      | some (.lt a b), some (.le b' c) =>
          if Term.beq b b' then some (.lt a c) else none
      | _, _ => none
  | .transLeLt p1 p2 =>
      match check env p1, check env p2 with
      | some (.le a b), some (.lt b' c) =>
          if Term.beq b b' then some (.lt a c) else none
      | _, _ => none
  | .addLe p1 p2 =>
      match check env p1, check env p2 with
      | some (.le a b), some (.le c d) => some (.le (.add a c) (.add b d))
      | _, _ => none
  | .mulConstLe k p =>
      if k ≥ 0 then
        match check env p with
        | some (.le a b) => some (.le (.mul (.const k) a) (.mul (.const k) b))
        | _ => none
      else none
  | .mulNonNegBounds aLo aHi bLo bHi =>
      match check env aLo, check env aHi, check env bLo, check env bHi with
      | some (.le (.const c1) a), some (.le a' bigA),
        some (.le (.const c2) b), some (.le b' bigB) =>
          if c1 == 0 && c2 == 0 && Term.beq a a' && Term.beq b b' then
            some (.le (.mul a b) (.mul bigA bigB))
          else none
      | _, _, _, _ => none
  | .mulNonNeg aLo bLo =>
      match check env aLo, check env bLo with
      | some (.le (.const c1) a), some (.le (.const c2) b) =>
          if c1 == 0 && c2 == 0 then some (.le (.const 0) (.mul a b)) else none
      | _, _ => none
  | .linearNorm a b =>
      if linearEq a b then some (.eq a b) else none
  | .tdivShrink aPos bGe2 =>
      match check env aPos, check env bGe2 with
      | some (.le (.const c1) a), some (.le (.const c2) b) =>
          if c1 == 1 && c2 == 2 then some (.lt (.tdiv a b) a) else none
      | _, _ => none
  | .tdivNonNeg aNn bPos =>
      match check env aNn, check env bPos with
      | some (.le (.const c1) a), some (.le (.const c2) b) =>
          if c1 == 0 && c2 == 1 then some (.le (.const 0) (.tdiv a b)) else none
      | _, _ => none
  | .contradictionLt p goal =>
      match check env p with
      | some (.lt a b) => if Term.beq a b then some goal else none
      | _ => none
  | .contradictionEqNe pEq pNe goal =>
      match check env pEq, check env pNe with
      | some (.eq a b), some (.ne a' b') =>
          if Term.beq a a' && Term.beq b b' then some goal else none
      | _, _ => none
  | .contradictionBool pT pF goal =>
      match check env pT, check env pF with
      | some (.boolTrue t), some (.boolFalse t') =>
          if Term.beq t t' then some goal else none
      | _, _ => none
  | .leNeToLt pLe pNe =>
      match check env pLe, check env pNe with
      | some (.le a b), some (.ne a' b') =>
          if Term.beq a a' && Term.beq b b' then some (.lt a b) else none
      | _, _ => none

def checkEqList (env : List Fact) : List Proof → Option (List Term × List Term)
  | [] => some ([], [])
  | p :: ps =>
      match check env p, checkEqList env ps with
      | some (.eq a b), some (as, bs) => some (a :: as, b :: bs)
      | _, _ => none

end

/-! ## Arithmetic helper lemmas -/

private theorem tdiv_shrink_int {x y : Int} (hx : 1 ≤ x) (hy : 2 ≤ y) :
    Int.tdiv x y < x := by
  cases x with
  | negSucc _ => omega
  | ofNat m =>
    cases y with
    | negSucc _ => omega
    | ofNat n =>
      change Int.ofNat (m / n) < Int.ofNat m
      have hm : 0 < m := by
        have : 1 ≤ m := Int.ofNat_le.mp hx
        omega
      have hn : 1 < n := by
        have : 2 ≤ n := Int.ofNat_le.mp hy
        omega
      exact Int.ofNat_lt.mpr (Nat.div_lt_self hm hn)

private theorem tdiv_nonneg_int {x y : Int} (hx : 0 ≤ x) (hy : 1 ≤ y) :
    0 ≤ Int.tdiv x y := by
  cases x with
  | negSucc _ => omega
  | ofNat m =>
    cases y with
    | negSucc _ => omega
    | ofNat n =>
      change (0 : Int) ≤ Int.ofNat (m / n)
      exact Int.natCast_nonneg (m / n)

private theorem mul_nonneg_bounds_int {a A b B : Int}
    (ha0 : 0 ≤ a) (haA : a ≤ A) (hb0 : 0 ≤ b) (hbB : b ≤ B) :
    a * b ≤ A * B := by
  have hA0 : 0 ≤ A := Int.le_trans ha0 haA
  have h1 : a * b ≤ A * b := Int.mul_le_mul_of_nonneg_right haA hb0
  have h2 : A * b ≤ A * B := Int.mul_le_mul_of_nonneg_left hbB hA0
  exact Int.le_trans h1 h2

/-! ## Soundness -/

private theorem checkEqList_sound (env : List Fact) (ps : List Proof)
    (v : Nat → Int) (fns : Nat → List Int → Int)
    (ih : ∀ p ∈ ps, ∀ f, check env p = some f → Fact.holds v fns f) :
    ∀ as bs, checkEqList env ps = some (as, bs) →
      Term.evalList v fns as = Term.evalList v fns bs := by
  induction ps with
  | nil =>
    intro as bs h
    simp only [checkEqList, Option.some.injEq, Prod.mk.injEq] at h
    rcases h with ⟨rfl, rfl⟩
    rfl
  | cons p ps ihs =>
    intro as bs h
    simp only [checkEqList] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | eq a b =>
        cases hps : checkEqList env ps with
        | none => rw [hps] at h; simp at h
        | some pair =>
          rcases pair with ⟨as', bs'⟩
          rw [hps] at h
          simp only [Option.some.injEq, Prod.mk.injEq] at h
          rcases h with ⟨rfl, rfl⟩
          simp only [Term.evalList]
          have hab : a.eval v fns = b.eval v fns := ih p (by simp) (.eq a b) hp
          have hrest := ihs (fun q hq => ih q (by simp [hq])) as' bs' hps
          rw [hab, hrest]
      | ne _ _ | le _ _ | lt _ _ | boolTrue _ | boolFalse _ => simp at h

/-- **Soundness of the certificate checker.** Any fact derived by `check` from
`env` holds in every interpretation `(v, fns)` satisfying all facts in `env`. -/
theorem check_sound (env : List Fact) (p : Proof) (f : Fact)
    (h : check env p = some f) :
    ∀ v fns, (∀ g ∈ env, Fact.holds v fns g) → Fact.holds v fns f := by
  intro v fns henv
  induction p using Proof.ind' generalizing f with
  | given idx =>
    simp only [check] at h
    exact henv f (List.mem_of_getElem? h)
  | refl t =>
    simp only [check, Option.some.injEq] at h
    subst h
    rfl
  | sym p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | eq a b =>
        simp only [Option.some.injEq] at h
        subst h
        exact (ih (.eq a b) hp).symm
      | _ => simp at h
  | transEq p1 p2 ih1 ih2 =>
    simp only [check] at h
    cases h1 : check env p1 with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env p2 with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | eq a b =>
          cases f2 with
          | eq b' c =>
            simp only at h
            split at h
            · rename_i heq
              simp only [Option.some.injEq] at h
              subst h
              have hbb' : b = b' := (Term.beq_iff b b').mp heq
              subst hbb'
              exact Eq.trans (ih1 (.eq a b) h1) (ih2 (.eq b c) h2)
            · simp at h
          | _ => simp at h
        | _ => simp at h
  | cong fnId args ih =>
    simp only [check] at h
    cases hargs : checkEqList env args with
    | none => rw [hargs] at h; simp at h
    | some pair =>
      rcases pair with ⟨as, bs⟩
      rw [hargs] at h
      simp only [Option.some.injEq] at h
      subst h
      simp only [Fact.holds, Term.eval]
      rw [checkEqList_sound env args v fns ih as bs hargs]
  | subst peq ptarget iheq ihtarget =>
    simp only [check] at h
    cases h1 : check env peq with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env ptarget with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | eq lhs rhs =>
          simp only [Option.some.injEq] at h
          subst h
          exact Fact.substTerm_holds v fns lhs rhs (iheq (.eq lhs rhs) h1) f2 (ihtarget f2 h2)
        | _ => simp at h
  | constLe a b =>
    simp only [check] at h
    split at h
    · rename_i hab
      simp only [Option.some.injEq] at h
      subst h
      exact hab
    · simp at h
  | constNe a b =>
    simp only [check] at h
    split at h
    · rename_i hab
      simp only [Option.some.injEq] at h
      subst h
      simp only [bne_iff_ne] at hab
      exact hab
    · simp at h
  | eqToLe p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | eq a b =>
        simp only [Option.some.injEq] at h
        subst h
        have hab := ih (.eq a b) hp
        simp only [Fact.holds] at hab ⊢
        omega
      | _ => simp at h
  | ltToLeSucc p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | lt a b =>
        simp only [Option.some.injEq] at h
        subst h
        have hab := ih (.lt a b) hp
        simp only [Fact.holds, Term.eval] at hab ⊢
        omega
      | _ => simp at h
  | leSuccToLt p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | le lhs b =>
        cases lhs with
        | add a c =>
          cases c with
          | const n =>
            simp only at h
            split at h
            · rename_i hc
              simp only [beq_iff_eq] at hc
              subst hc
              simp only [Option.some.injEq] at h
              subst h
              have hab := ih (.le (.add a (.const 1)) b) hp
              simp only [Fact.holds, Term.eval] at hab ⊢
              omega
            · simp at h
          | _ => simp at h
        | _ => simp at h
      | _ => simp at h
  | ltToLe p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | lt a b =>
        simp only [Option.some.injEq] at h
        subst h
        have hab := ih (.lt a b) hp
        simp only [Fact.holds] at hab ⊢
        omega
      | _ => simp at h
  | ltToNe p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | lt a b =>
        simp only [Option.some.injEq] at h
        subst h
        have hab := ih (.lt a b) hp
        simp only [Fact.holds] at hab ⊢
        omega
      | _ => simp at h
  | neSym p ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | ne a b =>
        simp only [Option.some.injEq] at h
        subst h
        exact (ih (.ne a b) hp).symm
      | _ => simp at h
  | transLe p1 p2 ih1 ih2 =>
    simp only [check] at h
    cases h1 : check env p1 with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env p2 with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le a b =>
          cases f2 with
          | le b' c =>
            simp only at h
            split at h
            · rename_i heq
              simp only [Option.some.injEq] at h
              subst h
              have hbb' : b = b' := (Term.beq_iff b b').mp heq
              subst hbb'
              have hle1 := ih1 (.le a b) h1
              have hle2 := ih2 (.le b c) h2
              simp only [Fact.holds] at hle1 hle2 ⊢
              omega
            · simp at h
          | _ => simp at h
        | _ => simp at h
  | transLtLe p1 p2 ih1 ih2 =>
    simp only [check] at h
    cases h1 : check env p1 with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env p2 with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | lt a b =>
          cases f2 with
          | le b' c =>
            simp only at h
            split at h
            · rename_i heq
              simp only [Option.some.injEq] at h
              subst h
              have hbb' : b = b' := (Term.beq_iff b b').mp heq
              subst hbb'
              have hlt1 := ih1 (.lt a b) h1
              have hle2 := ih2 (.le b c) h2
              simp only [Fact.holds] at hlt1 hle2 ⊢
              omega
            · simp at h
          | _ => simp at h
        | _ => simp at h
  | transLeLt p1 p2 ih1 ih2 =>
    simp only [check] at h
    cases h1 : check env p1 with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env p2 with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le a b =>
          cases f2 with
          | lt b' c =>
            simp only at h
            split at h
            · rename_i heq
              simp only [Option.some.injEq] at h
              subst h
              have hbb' : b = b' := (Term.beq_iff b b').mp heq
              subst hbb'
              have hle1 := ih1 (.le a b) h1
              have hlt2 := ih2 (.lt b c) h2
              simp only [Fact.holds] at hle1 hlt2 ⊢
              omega
            · simp at h
          | _ => simp at h
        | _ => simp at h
  | addLe p1 p2 ih1 ih2 =>
    simp only [check] at h
    cases h1 : check env p1 with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env p2 with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le a b =>
          cases f2 with
          | le c d =>
            simp only [Option.some.injEq] at h
            subst h
            have hle1 := ih1 (.le a b) h1
            have hle2 := ih2 (.le c d) h2
            simp only [Fact.holds, Term.eval] at hle1 hle2 ⊢
            omega
          | _ => simp at h
        | _ => simp at h
  | mulConstLe k p ih =>
    simp only [check] at h
    split at h
    · rename_i hk
      cases hp : check env p with
      | none => rw [hp] at h; simp at h
      | some fp =>
        rw [hp] at h
        cases fp with
        | le a b =>
          simp only [Option.some.injEq] at h
          subst h
          have hab := ih (.le a b) hp
          simp only [Fact.holds, Term.eval] at hab ⊢
          exact Int.mul_le_mul_of_nonneg_left hab hk
        | _ => simp at h
    · simp at h
  | mulNonNegBounds aLo aHi bLo bHi ihaLo ihaHi ihbLo ihbHi =>
    simp only [check] at h
    cases h1 : check env aLo with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env aHi with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases h3 : check env bLo with
        | none => rw [h3] at h; simp at h
        | some f3 =>
          rw [h3] at h
          cases h4 : check env bHi with
          | none => rw [h4] at h; simp at h
          | some f4 =>
            rw [h4] at h
            cases f1 with
            | le z1 a =>
              cases z1 with
              | const c1 =>
                cases f2 with
                | le a' bigA =>
                  cases f3 with
                  | le z2 b =>
                    cases z2 with
                    | const c2 =>
                      cases f4 with
                      | le b' bigB =>
                        simp only at h
                        split at h
                        · rename_i heq
                          simp only [Bool.and_eq_true, beq_iff_eq, Term.beq_iff] at heq
                          rcases heq with ⟨⟨⟨rfl, rfl⟩, rfl⟩, rfl⟩
                          simp only [Option.some.injEq] at h
                          subst h
                          have ha0 := ihaLo (.le (.const 0) a) h1
                          have haA := ihaHi (.le a bigA) h2
                          have hb0 := ihbLo (.le (.const 0) b) h3
                          have hbB := ihbHi (.le b bigB) h4
                          simp only [Fact.holds, Term.eval] at ha0 haA hb0 hbB ⊢
                          exact mul_nonneg_bounds_int ha0 haA hb0 hbB
                        · simp at h
                      | _ => simp at h
                    | _ => simp at h
                  | _ => simp at h
                | _ => simp at h
              | _ => simp at h
            | _ => simp at h
  | mulNonNeg aLo bLo ihaLo ihbLo =>
    simp only [check] at h
    cases h1 : check env aLo with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env bLo with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le z1 a =>
          cases z1 with
          | const c1 =>
            cases f2 with
            | le z2 b =>
              cases z2 with
              | const c2 =>
                simp only at h
                split at h
                · rename_i hc
                  simp only [Bool.and_eq_true, beq_iff_eq] at hc
                  rcases hc with ⟨rfl, rfl⟩
                  simp only [Option.some.injEq] at h
                  subst h
                  have ha0 := ihaLo (.le (.const 0) a) h1
                  have hb0 := ihbLo (.le (.const 0) b) h2
                  simp only [Fact.holds, Term.eval] at ha0 hb0 ⊢
                  exact Int.mul_nonneg ha0 hb0
                · simp at h
              | _ => simp at h
            | _ => simp at h
          | _ => simp at h
        | _ => simp at h
  | linearNorm a b =>
    simp only [check] at h
    split at h
    · rename_i hlin
      simp only [Option.some.injEq] at h
      subst h
      exact linearEq_sound a b hlin v fns
    · simp at h
  | tdivShrink aPos bGe2 iha ihb =>
    simp only [check] at h
    cases h1 : check env aPos with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env bGe2 with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le c1 a =>
          cases c1 with
          | const n1 =>
            cases f2 with
            | le c2 b =>
              cases c2 with
              | const n2 =>
                simp only at h
                split at h
                · rename_i hc
                  simp only [Bool.and_eq_true, beq_iff_eq] at hc
                  rcases hc with ⟨rfl, rfl⟩
                  simp only [Option.some.injEq] at h
                  subst h
                  have ha := iha (.le (.const 1) a) h1
                  have hb := ihb (.le (.const 2) b) h2
                  simp only [Fact.holds, Term.eval] at ha hb ⊢
                  exact tdiv_shrink_int ha hb
                · simp at h
              | _ => simp at h
            | _ => simp at h
          | _ => simp at h
        | _ => simp at h
  | tdivNonNeg aNn bPos iha ihb =>
    simp only [check] at h
    cases h1 : check env aNn with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env bPos with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le c0 a =>
          cases c0 with
          | const n0 =>
            cases f2 with
            | le c1 b =>
              cases c1 with
              | const n1 =>
                simp only at h
                split at h
                · rename_i hc
                  simp only [Bool.and_eq_true, beq_iff_eq] at hc
                  rcases hc with ⟨rfl, rfl⟩
                  simp only [Option.some.injEq] at h
                  subst h
                  have ha := iha (.le (.const 0) a) h1
                  have hb := ihb (.le (.const 1) b) h2
                  simp only [Fact.holds, Term.eval] at ha hb ⊢
                  exact tdiv_nonneg_int ha hb
                · simp at h
              | _ => simp at h
            | _ => simp at h
          | _ => simp at h
        | _ => simp at h
  | contradictionLt p goal ih =>
    simp only [check] at h
    cases hp : check env p with
    | none => rw [hp] at h; simp at h
    | some fp =>
      rw [hp] at h
      cases fp with
      | lt a b =>
        simp only at h
        split at h
        · rename_i heq
          have hab : a = b := (Term.beq_iff a b).mp heq
          subst hab
          have hlt := ih (.lt a a) hp
          simp only [Fact.holds] at hlt
          omega
        · simp at h
      | _ => simp at h
  | contradictionEqNe pEq pNe goal ihEq ihNe =>
    simp only [check] at h
    cases h1 : check env pEq with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env pNe with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | eq a b =>
          cases f2 with
          | ne a' b' =>
            simp only at h
            split at h
            · rename_i heq
              simp only [Bool.and_eq_true, Term.beq_iff] at heq
              rcases heq with ⟨rfl, rfl⟩
              exact False.elim (ihNe (.ne a b) h2 (ihEq (.eq a b) h1))
            · simp at h
          | _ => simp at h
        | _ => simp at h
  | contradictionBool pT pF goal ihT ihF =>
    simp only [check] at h
    cases h1 : check env pT with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env pF with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | boolTrue t =>
          cases f2 with
          | boolFalse t' =>
            simp only at h
            split at h
            · rename_i heq
              have htt' : t = t' := (Term.beq_iff t t').mp heq
              subst htt'
              exact False.elim (ihT (.boolTrue t) h1 (ihF (.boolFalse t) h2))
            · simp at h
          | _ => simp at h
        | _ => simp at h
  | leNeToLt pLe pNe ihLe ihNe =>
    simp only [check] at h
    cases h1 : check env pLe with
    | none => rw [h1] at h; simp at h
    | some f1 =>
      rw [h1] at h
      cases h2 : check env pNe with
      | none => rw [h2] at h; simp at h
      | some f2 =>
        rw [h2] at h
        cases f1 with
        | le a b =>
          cases f2 with
          | ne a' b' =>
            simp only at h
            split at h
            · rename_i heq
              simp only [Bool.and_eq_true, Term.beq_iff] at heq
              rcases heq with ⟨rfl, rfl⟩
              simp only [Option.some.injEq] at h
              subst h
              have hle := ihLe (.le a b) h1
              have hne := ihNe (.ne a b) h2
              simp only [Fact.holds] at hle hne ⊢
              omega
            · simp at h
          | _ => simp at h
        | _ => simp at h

end Buri.Verify
