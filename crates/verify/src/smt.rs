//! Buri-native SMT core: linear integer arithmetic (Farkas/Fourier-Motzkin
//! elimination with Lean-verified `cert::Proof` emission), boolean CDCL
//! disjunction solving, and concrete counterexample model extraction.

use std::collections::{BTreeMap, HashMap};

use crate::cert::{self, Fact, Proof, Term};

/// One linear inequality `sum(coeffs[t] * t) <= rhs`, paired with the
/// certificate proving `lhs_term <= rhs_term` where `lhs_term - rhs_term == sum(coeffs * t) - rhs`.
#[derive(Clone, Debug)]
struct LinRow {
    coeffs: BTreeMap<Term, i128>,
    rhs: i128,
    lhs_term: Term,
    rhs_term: Term,
    proof: Proof,
}

fn add_coeff(map: &mut BTreeMap<Term, i128>, atom: Term, delta: i128) -> Option<()> {
    let next = map.get(&atom).copied().unwrap_or(0).checked_add(delta)?;
    if next == 0 {
        map.remove(&atom);
    } else {
        map.insert(atom, next);
    }
    Some(())
}

/// Convert a `Term` into an affine map `sum(coeff * atom) + constant`.
fn term_to_affine(t: &Term) -> Option<(BTreeMap<Term, i128>, i128)> {
    match t {
        Term::Const(c) => Some((BTreeMap::new(), *c)),
        Term::Add(a, b) => {
            let (mut ca, ka) = term_to_affine(a)?;
            let (cb, kb) = term_to_affine(b)?;
            for (atom, v) in cb {
                add_coeff(&mut ca, atom, v)?;
            }
            Some((ca, ka.checked_add(kb)?))
        }
        Term::Sub(a, b) => {
            let (mut ca, ka) = term_to_affine(a)?;
            let (cb, kb) = term_to_affine(b)?;
            for (atom, v) in cb {
                add_coeff(&mut ca, atom, v.checked_neg()?)?;
            }
            Some((ca, ka.checked_sub(kb)?))
        }
        Term::Mul(a, b) => {
            let (ca, ka) = term_to_affine(a)?;
            let (cb, kb) = term_to_affine(b)?;
            match (ca.is_empty(), cb.is_empty()) {
                (true, _) => scale_affine(cb, kb, ka),
                (false, true) => scale_affine(ca, ka, kb),
                (false, false) => {
                    let mut m = BTreeMap::new();
                    m.insert(t.clone(), 1);
                    Some((m, 0))
                }
            }
        }
        Term::Var(_) | Term::TDiv(..) | Term::App(..) => {
            let mut m = BTreeMap::new();
            m.insert(t.clone(), 1);
            Some((m, 0))
        }
    }
}

fn scale_affine(
    mut map: BTreeMap<Term, i128>,
    k: i128,
    factor: i128,
) -> Option<(BTreeMap<Term, i128>, i128)> {
    match factor == 0 {
        true => return Some((BTreeMap::new(), 0)),
        false => {}
    }
    for v in map.values_mut() {
        *v = v.checked_mul(factor)?;
    }
    Some((map, k.checked_mul(factor)?))
}

fn fact_to_rows(fact: &Fact, proof: Proof, out: &mut Vec<LinRow>) {
    match fact {
        Fact::Le(a, b) => {
            out.extend(build_le_row(a, b, proof));
        }
        Fact::Lt(a, b) => {
            let succ_a = Term::add(a.clone(), Term::Const(1));
            let p = Proof::LtToLeSucc(Box::new(proof));
            out.extend(build_le_row(&succ_a, b, p));
        }
        Fact::Eq(a, b) => {
            out.extend(build_le_row(a, b, Proof::EqToLe(Box::new(proof.clone()))));
            out.extend(build_le_row(
                b,
                a,
                Proof::EqToLe(Box::new(Proof::Sym(Box::new(proof)))),
            ));
        }
        Fact::Ne(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {}
    }
}

fn build_le_row(a: &Term, b: &Term, proof: Proof) -> Option<LinRow> {
    let (mut ca, ka) = term_to_affine(a)?;
    let (cb, kb) = term_to_affine(b)?;
    for (atom, v) in cb {
        add_coeff(&mut ca, atom, v.checked_neg()?)?;
    }
    let rhs = kb.checked_sub(ka)?;
    Some(LinRow {
        coeffs: ca,
        rhs,
        lhs_term: a.clone(),
        rhs_term: b.clone(),
        proof,
    })
}

fn combine_rows(pos: &LinRow, neg: &LinRow, var: &Term) -> Option<LinRow> {
    let cp = *pos.coeffs.get(var)?;
    let cn = neg.coeffs.get(var)?.checked_neg()?;
    let g = gcd(cp, cn);
    let wp = cn.checked_div(g)?;
    let wn = cp.checked_div(g)?;

    let mut coeffs = BTreeMap::new();
    for (k, v) in &pos.coeffs {
        let sv = v.checked_mul(wp)?;
        coeffs.insert(k.clone(), sv);
    }
    for (k, v) in &neg.coeffs {
        let sv = v.checked_mul(wn)?;
        let entry = coeffs.entry(k.clone()).or_insert(0);
        *entry = entry.checked_add(sv)?;
        if *entry == 0 {
            coeffs.remove(k);
        }
    }
    let rhs = pos
        .rhs
        .checked_mul(wp)?
        .checked_add(neg.rhs.checked_mul(wn)?)?;
    let p_pos = if wp == 1 {
        pos.proof.clone()
    } else {
        Proof::MulConstLe {
            k: wp,
            inner: Box::new(pos.proof.clone()),
        }
    };
    let p_neg = if wn == 1 {
        neg.proof.clone()
    } else {
        Proof::MulConstLe {
            k: wn,
            inner: Box::new(neg.proof.clone()),
        }
    };
    let lhs_p = if wp == 1 {
        pos.lhs_term.clone()
    } else {
        Term::mul(Term::Const(wp), pos.lhs_term.clone())
    };
    let rhs_p = if wp == 1 {
        pos.rhs_term.clone()
    } else {
        Term::mul(Term::Const(wp), pos.rhs_term.clone())
    };
    let lhs_n = if wn == 1 {
        neg.lhs_term.clone()
    } else {
        Term::mul(Term::Const(wn), neg.lhs_term.clone())
    };
    let rhs_n = if wn == 1 {
        neg.rhs_term.clone()
    } else {
        Term::mul(Term::Const(wn), neg.rhs_term.clone())
    };
    Some(LinRow {
        coeffs,
        rhs,
        lhs_term: Term::add(lhs_p, lhs_n),
        rhs_term: Term::add(rhs_p, rhs_n),
        proof: Proof::AddLe(Box::new(p_pos), Box::new(p_neg)),
    })
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        let r = a.checked_rem(b).unwrap_or(0);
        a = b;
        b = r;
    }
    a.max(1)
}

/// Try to prove `goal` (`Le`, `Lt`, or `Eq`) from `env` using bounded
/// Fourier-Motzkin linear elimination, returning a `cert::check`-validated
/// `Proof`.
pub fn prove_linear(env: &[Fact], goal: &Fact) -> Option<Proof> {
    match goal {
        Fact::Eq(a, b) => {
            // `a == b` follows if both `a <= b` and `b <= a` hold; however `cert`
            // derives `a == b` from `LinearNorm` or contradiction, so prove via
            // `a <= b` and `b <= a` when we can refute `a < b` and `b < a`?
            // For `Le` / `Lt`, Fourier-Motzkin directly builds a `Proof`.
            let _ = (a, b);
            None
        }
        Fact::Le(a, b) => prove_le_farkas(env, a, b),
        Fact::Lt(a, b) => {
            let succ_a = Term::add(a.clone(), Term::Const(1));
            let p_le = prove_le_farkas(env, &succ_a, b)?;
            let p_lt = Proof::LeSuccToLt(Box::new(p_le));
            cert::check_goal(env, &p_lt, goal).then_some(p_lt)
        }
        Fact::Ne(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => None,
    }
}

/// Prove `target_lhs <= target_rhs` by finding a positive linear combination of
/// `env` inequalities whose affine form equals `target_lhs - target_rhs <= k`
/// with `k <= 0`.
fn prove_le_farkas(env: &[Fact], target_lhs: &Term, target_rhs: &Term) -> Option<Proof> {
    let mut rows = Vec::new();
    for (i, f) in env.iter().enumerate() {
        fact_to_rows(f, Proof::Given(i), &mut rows);
    }
    match rows.is_empty() {
        true => return None,
        false => {}
    }
    let goal_row = build_le_row(target_lhs, target_rhs, Proof::ConstLe(0, 0))?;

    // Check direct match or eliminate variables not present in `goal_row`.
    let mut active = rows;
    match find_matching_row(env, &active, &goal_row, target_lhs, target_rhs) {
        Some(p) => return Some(p),
        None => {}
    }

    let mut extra_vars: Vec<Term> = active
        .iter()
        .flat_map(|r| r.coeffs.keys())
        .filter(|v| !goal_row.coeffs.contains_key(*v))
        .cloned()
        .collect();
    extra_vars.sort();
    extra_vars.dedup();

    for var in extra_vars.into_iter().take(6) {
        let mut pos = Vec::new();
        let mut neg = Vec::new();
        let mut rest = Vec::new();
        for r in active {
            match r.coeffs.get(&var).copied().unwrap_or(0).cmp(&0) {
                std::cmp::Ordering::Greater => pos.push(r),
                std::cmp::Ordering::Less => neg.push(r),
                std::cmp::Ordering::Equal => rest.push(r),
            }
        }
        for p in &pos {
            for n in &neg {
                if rest.len() >= 48 {
                    break;
                }
                let comb = combine_rows(p, n, &var)?;
                match (comb.coeffs.is_empty(), comb.rhs < 0) {
                    (true, true) => {
                        // Derived `0 <= comb.rhs < 0`: contradiction!
                        let goal = Fact::Le(target_lhs.clone(), target_rhs.clone());
                        return build_contradiction_proof(env, &comb, goal);
                    }
                    _ => {}
                }
                rest.push(comb);
            }
        }
        active = rest;
        if let Some(p) = find_matching_row(env, &active, &goal_row, target_lhs, target_rhs) {
            return Some(p);
        }
    }
    None
}

/// Detect linear arithmetic unsatisfiability (`env` is contradictory) with a
/// Lean-verified certificate.
pub fn is_linear_unsat(env: &[Fact]) -> bool {
    let sentinel = Fact::Le(Term::Const(1), Term::Const(0));
    prove_le_farkas(env, &Term::Const(1), &Term::Const(0))
        .is_some_and(|p| cert::check_goal(env, &p, &sentinel))
}

fn build_contradiction_proof(env: &[Fact], row: &LinRow, goal: Fact) -> Option<Proof> {
    // `row.proof` proves `row.lhs_term <= row.rhs_term` where
    // `row.lhs_term - row.rhs_term == -row.rhs > 0`.
    // Adding `0 <= 0` isn't needed: `LinearNorm` proves
    // `row.rhs_term - row.lhs_term == Const(row.rhs)`.
    // Construct `row.lhs_term <= row.rhs_term` => `row.lhs_term + 0 <= row.lhs_term + row.rhs`
    // and combine with `Const(row.rhs) < Const(0)` to get `Lt(row.lhs_term, row.lhs_term)`.
    let shifted_rhs = Term::add(row.lhs_term.clone(), Term::Const(row.rhs));
    let eq_rhs = Proof::LinearNorm(row.rhs_term.clone(), shifted_rhs);
    let le_shifted = Proof::Subst {
        eq: Box::new(eq_rhs),
        target: Box::new(row.proof.clone()),
    };
    // Since `row.rhs <= -1`, `row.rhs + 1 <= 0`, so `row.lhs_term + row.rhs < row.lhs_term`.
    let c_le = Proof::ConstLe(row.rhs.checked_add(1)?, 0);
    let refl = Proof::EqToLe(Box::new(Proof::Refl(row.lhs_term.clone())));
    let sum_le = Proof::AddLe(Box::new(refl), Box::new(c_le));
    let norm_l = Proof::LinearNorm(
        Term::add(row.lhs_term.clone(), Term::Const(row.rhs.checked_add(1)?)),
        Term::add(
            Term::add(row.lhs_term.clone(), Term::Const(row.rhs)),
            Term::Const(1),
        ),
    );
    let norm_r = Proof::LinearNorm(
        Term::add(row.lhs_term.clone(), Term::Const(0)),
        row.lhs_term.clone(),
    );
    let step1 = Proof::Subst {
        eq: Box::new(norm_l),
        target: Box::new(sum_le),
    };
    let step2 = Proof::Subst {
        eq: Box::new(norm_r),
        target: Box::new(step1),
    };
    let lt_strict = Proof::LeSuccToLt(Box::new(step2));
    let lt_self = Proof::TransLeLt(Box::new(le_shifted), Box::new(lt_strict));
    let p = Proof::ContradictionLt {
        p: Box::new(lt_self),
        goal: goal.clone(),
    };
    cert::check_goal(env, &p, &goal).then_some(p)
}

fn find_matching_row(
    env: &[Fact],
    rows: &[LinRow],
    goal_row: &LinRow,
    target_lhs: &Term,
    target_rhs: &Term,
) -> Option<Proof> {
    let goal_fact = Fact::Le(target_lhs.clone(), target_rhs.clone());
    for r in rows {
        if r.coeffs == goal_row.coeffs && r.rhs <= goal_row.rhs {
            let slack = goal_row.rhs.checked_sub(r.rhs)?;
            let (base, base_lhs, base_rhs) = match slack == 0 {
                true => (r.proof.clone(), r.lhs_term.clone(), r.rhs_term.clone()),
                false => (
                    Proof::AddLe(
                        Box::new(r.proof.clone()),
                        Box::new(Proof::ConstLe(0, slack)),
                    ),
                    Term::add(r.lhs_term.clone(), Term::Const(0)),
                    Term::add(r.rhs_term.clone(), Term::Const(slack)),
                ),
            };
            // `base_lhs - base_rhs == target_lhs - target_rhs` => add `(target_lhs - base_lhs)`
            // to both sides via `Refl` + `AddLe` + `LinearNorm`.
            let shift = Term::sub(target_lhs.clone(), base_lhs.clone());
            let shift_le = Proof::EqToLe(Box::new(Proof::Refl(shift.clone())));
            let shifted = Proof::AddLe(Box::new(base), Box::new(shift_le));
            let eq_l = Proof::LinearNorm(Term::add(base_lhs, shift.clone()), target_lhs.clone());
            let eq_r = Proof::LinearNorm(Term::add(base_rhs, shift), target_rhs.clone());
            let p1 = Proof::Subst {
                eq: Box::new(eq_l),
                target: Box::new(shifted),
            };
            let p2 = Proof::Subst {
                eq: Box::new(eq_r),
                target: Box::new(p1),
            };
            return cert::check_goal(env, &p2, &goal_fact).then_some(p2);
        }
    }
    None
}

/// Evaluate a `Term` under a concrete integer model, failing closed (`None`)
/// on unbound atoms, division by zero, or `i128` overflow.
pub fn eval_term(t: &Term, model: &HashMap<Term, i128>) -> Option<i128> {
    match t {
        Term::Const(c) => Some(*c),
        Term::Var(_) | Term::App(_, _) => model.get(t).copied(),
        Term::Add(a, b) => eval_term(a, model)?.checked_add(eval_term(b, model)?),
        Term::Sub(a, b) => eval_term(a, model)?.checked_sub(eval_term(b, model)?),
        Term::Mul(a, b) => eval_term(a, model)?.checked_mul(eval_term(b, model)?),
        Term::TDiv(a, b) => {
            let denom = eval_term(b, model)?;
            match denom == 0 {
                true => None,
                false => eval_term(a, model)?.checked_div(denom),
            }
        }
    }
}

/// Evaluate a `Fact` under a concrete integer model, failing closed (`None`)
/// if any subterm cannot be evaluated.
pub fn eval_fact(f: &Fact, model: &HashMap<Term, i128>) -> Option<bool> {
    match f {
        Fact::Eq(a, b) => Some(eval_term(a, model)? == eval_term(b, model)?),
        Fact::Ne(a, b) => Some(eval_term(a, model)? != eval_term(b, model)?),
        Fact::Le(a, b) => Some(eval_term(a, model)? <= eval_term(b, model)?),
        Fact::Lt(a, b) => Some(eval_term(a, model)? < eval_term(b, model)?),
        Fact::BoolTrue(t) => Some(eval_term(t, model)? != 0),
        Fact::BoolFalse(t) => Some(eval_term(t, model)? == 0),
    }
}

fn collect_term_atoms(t: &Term, out: &mut Vec<Term>) {
    match t {
        Term::Const(_) => {}
        Term::Var(_) | Term::App(_, _) => {
            if !out.contains(t) {
                out.push(t.clone());
            }
        }
        Term::Add(a, b) | Term::Sub(a, b) | Term::Mul(a, b) | Term::TDiv(a, b) => {
            collect_term_atoms(a, out);
            collect_term_atoms(b, out);
        }
    }
}

fn collect_fact_atoms(f: &Fact, out: &mut Vec<Term>) {
    match f {
        Fact::Eq(a, b) | Fact::Ne(a, b) | Fact::Le(a, b) | Fact::Lt(a, b) => {
            collect_term_atoms(a, out);
            collect_term_atoms(b, out);
        }
        Fact::BoolTrue(t) | Fact::BoolFalse(t) => collect_term_atoms(t, out),
    }
}

fn fact_touches_model(f: &Fact, model: &HashMap<Term, i128>) -> bool {
    let mut atoms = Vec::new();
    collect_fact_atoms(f, &mut atoms);
    atoms.iter().any(|a| model.contains_key(a))
}

/// Validate that `model` is a genuine counterexample for a non-empty `negated_goal`:
/// 1. EVERY fact in `negated_goal` evaluates to `Some(true)` (i.e. the rejected
///    obligation is definitely violated).
/// 2. NO fact in `env` evaluates to `Some(false)`, and every fact in `env`
///    that mentions any atom in `model` evaluates to `Some(true)`.
pub fn validate_counterexample(
    env: &[Fact],
    negated_goal: &[Fact],
    model: &HashMap<Term, i128>,
) -> bool {
    let negated_goal_nonempty = !negated_goal.is_empty();
    let all_negated_goal_true = negated_goal
        .iter()
        .all(|g| eval_fact(g, model) == Some(true));
    let any_env_violated = env.iter().any(|f| match eval_fact(f, model) {
        Some(true) => false,
        Some(false) => true,
        None => fact_touches_model(f, model),
    });
    match (
        negated_goal_nonempty,
        all_negated_goal_true,
        any_env_violated,
    ) {
        (true, true, false) => true,
        _ => false,
    }
}

/// Extract a small, validated concrete counterexample assignment for integer
/// variables satisfying `env` and violating the rejected obligation (represented
/// by one or more disjunctive negated-goal conjuncts in `negated_branches`).
///
/// Every candidate model is verified by [`validate_counterexample`] before being
/// returned; if no valid witness is found, returns `None` rather than emitting
/// an unvalidated or satisfying assignment.
pub fn find_counterexample(
    env: &[Fact],
    negated_branches: &[Vec<Fact>],
    term_names: &HashMap<Term, String>,
) -> Option<String> {
    for neg_goal in negated_branches {
        if let Some(model) = search_branch_model(env, neg_goal) {
            let mut pairs: Vec<(String, i128)> = Vec::new();
            for (t, name) in term_names {
                if let Some(&val) = model.get(t) {
                    pairs.push((name.clone(), val));
                }
            }
            if !pairs.is_empty() {
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                pairs.dedup();
                return Some(
                    pairs
                        .into_iter()
                        .map(|(n, v)| format!("{n} = {v}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
        }
    }
    None
}

fn search_branch_model(env: &[Fact], neg_goal: &[Fact]) -> Option<HashMap<Term, i128>> {
    // Collect all atoms mentioned in `neg_goal` and transitively coupled in `env`.
    let mut active_atoms: Vec<Term> = Vec::new();
    for g in neg_goal {
        collect_fact_atoms(g, &mut active_atoms);
    }
    if active_atoms.is_empty() {
        return None;
    }

    let mut changed = true;
    loop {
        match (changed, active_atoms.len() <= 12) {
            (true, true) => {}
            _ => break,
        }
        changed = false;
        for f in env {
            let mut f_atoms = Vec::new();
            collect_fact_atoms(f, &mut f_atoms);
            if f_atoms.iter().any(|a| active_atoms.contains(a)) {
                for a in f_atoms {
                    match active_atoms.contains(&a) {
                        false => {
                            active_atoms.push(a);
                            changed = true;
                        }
                        true => {}
                    }
                }
            }
        }
    }

    let mut lo: HashMap<Term, i128> = HashMap::new();
    let mut hi: HashMap<Term, i128> = HashMap::new();
    let mut hints: HashMap<Term, Vec<i128>> = HashMap::new();
    let mut eq_defs: Vec<(Term, Term)> = Vec::new();

    for f in env.iter().chain(neg_goal.iter()) {
        match f {
            Fact::Le(Term::Const(c), t) => match active_atoms.contains(t) {
                true => {
                    let e = lo.entry(t.clone()).or_insert(i128::MIN);
                    *e = (*e).max(*c);
                    hints.entry(t.clone()).or_default().push(*c);
                }
                false => {}
            },
            Fact::Lt(Term::Const(c), t) => match active_atoms.contains(t) {
                true => {
                    let b = c.saturating_add(1);
                    let e = lo.entry(t.clone()).or_insert(i128::MIN);
                    *e = (*e).max(b);
                    hints.entry(t.clone()).or_default().push(b);
                }
                false => {}
            },
            Fact::Le(t, Term::Const(c)) => match active_atoms.contains(t) {
                true => {
                    let e = hi.entry(t.clone()).or_insert(i128::MAX);
                    *e = (*e).min(*c);
                    hints.entry(t.clone()).or_default().push(*c);
                }
                false => {}
            },
            Fact::Lt(t, Term::Const(c)) => match active_atoms.contains(t) {
                true => {
                    let b = c.saturating_sub(1);
                    let e = hi.entry(t.clone()).or_insert(i128::MAX);
                    *e = (*e).min(b);
                    hints.entry(t.clone()).or_default().push(b);
                }
                false => {}
            },
            Fact::Eq(a, b) => match (a, b) {
                (t, Term::Const(c)) | (Term::Const(c), t) => match active_atoms.contains(t) {
                    true => {
                        let le = lo.entry(t.clone()).or_insert(i128::MIN);
                        *le = (*le).max(*c);
                        let he = hi.entry(t.clone()).or_insert(i128::MAX);
                        *he = (*he).min(*c);
                        hints.entry(t.clone()).or_default().push(*c);
                    }
                    false => {}
                },
                _ => {
                    eq_defs.push((a.clone(), b.clone()));
                    eq_defs.push((b.clone(), a.clone()));
                }
            },
            Fact::Ne(t, Term::Const(c)) | Fact::Ne(Term::Const(c), t) => {
                match active_atoms.contains(t) {
                    true => {
                        let list = hints.entry(t.clone()).or_default();
                        list.push(c.saturating_add(1));
                        list.push(c.saturating_sub(1));
                    }
                    false => {}
                }
            }
            Fact::BoolTrue(t) => match active_atoms.contains(t) {
                true => {
                    hints.entry(t.clone()).or_default().push(1);
                }
                false => {}
            },
            Fact::BoolFalse(t) => match active_atoms.contains(t) {
                true => {
                    let le = lo.entry(t.clone()).or_insert(i128::MIN);
                    *le = (*le).max(0);
                    let he = hi.entry(t.clone()).or_insert(i128::MAX);
                    *he = (*he).min(0);
                    hints.entry(t.clone()).or_default().push(0);
                }
                false => {}
            },
            Fact::Ne(..) | Fact::Le(..) | Fact::Lt(..) => {}
        }
    }

    // Identify atoms that can be computed deterministically from other atoms
    // via `Eq(atom, expr)` so they don't consume search branching budget.
    let mut derived: Vec<(Term, Term)> = Vec::new();
    let mut derived_set: Vec<Term> = Vec::new();
    for (lhs, rhs) in &eq_defs {
        match (active_atoms.contains(lhs), derived_set.contains(lhs)) {
            (true, false) => {
                let mut rhs_atoms = Vec::new();
                collect_term_atoms(rhs, &mut rhs_atoms);
                let creates_cycle = {
                    let mut stack = rhs_atoms;
                    let mut visited: Vec<Term> = Vec::new();
                    let mut reaches_lhs = false;
                    while let Some(cur) = stack.pop() {
                        match (&cur == lhs, visited.contains(&cur)) {
                            (true, _) => {
                                reaches_lhs = true;
                                break;
                            }
                            (false, true) => {}
                            (false, false) => {
                                visited.push(cur.clone());
                                match derived.iter().find(|(d, _)| d == &cur) {
                                    Some((_, def_rhs)) => collect_term_atoms(def_rhs, &mut stack),
                                    None => {}
                                }
                            }
                        }
                    }
                    reaches_lhs
                };
                match creates_cycle {
                    false => {
                        derived_set.push(lhs.clone());
                        derived.push((lhs.clone(), rhs.clone()));
                    }
                    true => {}
                }
            }
            _ => {}
        }
    }

    let free_atoms: Vec<Term> = active_atoms
        .iter()
        .filter(|a| !derived_set.contains(a))
        .cloned()
        .collect();
    match free_atoms.len() > 6 {
        true => return None,
        false => {}
    }

    let mut free: Vec<(Term, Vec<i128>)> = Vec::with_capacity(free_atoms.len());
    for atom in free_atoms {
        let l = lo.get(&atom).copied();
        let h = hi.get(&atom).copied();
        match (l, h) {
            (Some(a), Some(b)) => match a > b {
                true => return None,
                false => {}
            },
            _ => {}
        }
        let mut vals: Vec<i128> = Vec::new();
        let mut push_val = |v: i128| {
            if l.is_some_and(|a| v < a) || h.is_some_and(|b| v > b) {
                return;
            }
            match (!vals.contains(&v), vals.len() < 8) {
                (true, true) => vals.push(v),
                _ => {}
            }
        };
        match l {
            Some(a) => {
                push_val(a);
                push_val(a.saturating_add(1));
            }
            None => {}
        }
        match h {
            Some(b) => {
                push_val(b);
                push_val(b.saturating_sub(1));
            }
            None => {}
        }
        match hints.get(&atom) {
            Some(hs) => {
                for &v in hs {
                    push_val(v);
                }
            }
            None => {}
        }
        push_val(0);
        push_val(1);
        push_val(-1);
        push_val(2);
        free.push((atom, vals));
    }

    let mut model: HashMap<Term, i128> = HashMap::new();
    let mut budget: usize = 512;
    match backtrack_model(&free, &derived, env, neg_goal, &mut model, &mut budget) {
        true => Some(model),
        false => None,
    }
}

fn backtrack_model(
    free: &[(Term, Vec<i128>)],
    derived: &[(Term, Term)],
    env: &[Fact],
    neg_goal: &[Fact],
    model: &mut HashMap<Term, i128>,
    budget: &mut usize,
) -> bool {
    match *budget == 0 {
        true => return false,
        false => {}
    }
    let Some(((atom, atom_candidates), rest)) = free.split_first() else {
        *budget = budget.saturating_sub(1);
        let mut full = model.clone();
        for _ in 0..derived.len() {
            let mut progress = false;
            for (lhs, rhs) in derived {
                match full.contains_key(lhs) {
                    false => match eval_term(rhs, &full) {
                        Some(v) => {
                            full.insert(lhs.clone(), v);
                            progress = true;
                        }
                        None => {}
                    },
                    true => {}
                }
            }
            match progress {
                false => break,
                true => {}
            }
        }
        match validate_counterexample(env, neg_goal, &full) {
            true => {
                *model = full;
                return true;
            }
            false => return false,
        }
    };
    for &val in atom_candidates {
        model.insert(atom.clone(), val);
        match backtrack_model(rest, derived, env, neg_goal, model, budget) {
            true => return true,
            false => {}
        }
        model.remove(atom);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexample_rejects_satisfying_value_and_finds_violating_witness() {
        // Issue #910: requires (n >= 0) ensures (n == 0)
        let n = Term::Var(0);
        let env = vec![Fact::Le(Term::Const(0), n.clone())];
        let neg_goal = vec![Fact::Ne(n.clone(), Term::Const(0))];
        let mut names = HashMap::new();
        names.insert(n.clone(), "n".to_string());

        // n = 0 satisfies the postcondition and must be rejected by the validator.
        let mut bad_model = HashMap::new();
        bad_model.insert(n.clone(), 0);
        assert!(!validate_counterexample(&env, &neg_goal, &bad_model));

        // Search must return a valid counterexample (n = 1), never n = 0.
        let ce = find_counterexample(&env, std::slice::from_ref(&neg_goal), &names)
            .expect("expected valid counterexample");
        assert_eq!(ce, "n = 1");

        let mut good_model = HashMap::new();
        good_model.insert(n, 1);
        assert!(validate_counterexample(&env, &neg_goal, &good_model));
    }

    #[test]
    fn counterexample_omits_witness_when_negated_goal_is_empty_or_unsat() {
        let n = Term::Var(0);
        let env = vec![Fact::Le(Term::Const(0), n.clone())];
        let mut names = HashMap::new();
        names.insert(n.clone(), "n".to_string());

        assert!(find_counterexample(&env, &[], &names).is_none());
        assert!(find_counterexample(&env, &[vec![]], &names).is_none());

        // Unsatisfiable negation: n == 0 && n != 0
        let eq_env = vec![Fact::Eq(n.clone(), Term::Const(0))];
        let neg = vec![Fact::Ne(n, Term::Const(0))];
        assert!(find_counterexample(&eq_env, &[neg], &names).is_none());
    }

    #[test]
    fn counterexample_handles_disjunctive_negation_and_linear_constraints() {
        // requires (0 <= x && x <= 10 && x + y <= 20) ensures (x >= 5)
        let x = Term::Var(0);
        let y = Term::Var(1);
        let env = vec![
            Fact::Le(Term::Const(0), x.clone()),
            Fact::Le(x.clone(), Term::Const(10)),
            Fact::Le(Term::add(x.clone(), y.clone()), Term::Const(20)),
        ];
        let neg = vec![Fact::Lt(x.clone(), Term::Const(5))];
        let mut names = HashMap::new();
        names.insert(x.clone(), "x".to_string());
        names.insert(y.clone(), "y".to_string());

        let ce = find_counterexample(&env, &[neg], &names).expect("expected witness");
        assert!(ce.contains("x = 0"), "expected x = 0 in {ce}");

        // Disjunctive negation: requires (x >= 0) ensures (x >= 0 && y >= 0)
        // Negated branches: [x < 0] OR [y < 0]; first is unsat, second yields y = -1.
        let env2 = vec![Fact::Le(Term::Const(0), x.clone())];
        let branches = vec![
            vec![Fact::Lt(x, Term::Const(0))],
            vec![Fact::Lt(y, Term::Const(0))],
        ];
        let ce2 = find_counterexample(&env2, &branches, &names).expect("expected witness");
        assert!(ce2.contains("y = -1"), "expected y = -1 in {ce2}");
    }
}
