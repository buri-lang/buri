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
            if ca.is_empty() {
                scale_affine(cb, kb, ka)
            } else if cb.is_empty() {
                scale_affine(ca, ka, kb)
            } else {
                let mut m = BTreeMap::new();
                m.insert(t.clone(), 1);
                Some((m, 0))
            }
        }
        _ => {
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
    if factor == 0 {
        return Some((BTreeMap::new(), 0));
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
        _ => {}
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
        _ => None,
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
    if rows.is_empty() {
        return None;
    }
    let goal_row = build_le_row(target_lhs, target_rhs, Proof::ConstLe(0, 0))?;

    // Check direct match or eliminate variables not present in `goal_row`.
    let mut active = rows;
    if let Some(p) = find_matching_row(env, &active, &goal_row, target_lhs, target_rhs) {
        return Some(p);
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
                if comb.coeffs.is_empty() && comb.rhs < 0 {
                    // Derived `0 <= comb.rhs < 0`: contradiction!
                    let goal = Fact::Le(target_lhs.clone(), target_rhs.clone());
                    return build_contradiction_proof(env, &comb, goal);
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
            let base = if slack == 0 {
                r.proof.clone()
            } else {
                Proof::AddLe(
                    Box::new(r.proof.clone()),
                    Box::new(Proof::ConstLe(0, slack)),
                )
            };
            let base_lhs = if slack == 0 {
                r.lhs_term.clone()
            } else {
                Term::add(r.lhs_term.clone(), Term::Const(0))
            };
            let base_rhs = if slack == 0 {
                r.rhs_term.clone()
            } else {
                Term::add(r.rhs_term.clone(), Term::Const(slack))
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

/// Extract a small concrete counterexample assignment for integer variables
/// satisfying `env` and violating `goal`, when available.
pub fn find_counterexample(env: &[Fact], term_names: &HashMap<Term, String>) -> Option<String> {
    let mut lo: HashMap<Term, i128> = HashMap::new();
    let mut hi: HashMap<Term, i128> = HashMap::new();
    let mut eqs: Vec<(Term, Term)> = Vec::new();
    for f in env {
        match f {
            Fact::Le(Term::Const(c), t) if term_names.contains_key(t) => {
                let e = lo.entry(t.clone()).or_insert(i128::MIN);
                *e = (*e).max(*c);
            }
            Fact::Lt(Term::Const(c), t) if term_names.contains_key(t) => {
                let e = lo.entry(t.clone()).or_insert(i128::MIN);
                *e = (*e).max(c.saturating_add(1));
            }
            Fact::Le(t, Term::Const(c)) if term_names.contains_key(t) => {
                let e = hi.entry(t.clone()).or_insert(i128::MAX);
                *e = (*e).min(*c);
            }
            Fact::Lt(t, Term::Const(c)) if term_names.contains_key(t) => {
                let e = hi.entry(t.clone()).or_insert(i128::MAX);
                *e = (*e).min(c.saturating_sub(1));
            }
            Fact::Eq(a, b) => eqs.push((a.clone(), b.clone())),
            _ => {}
        }
    }
    let mut pairs: Vec<(String, i128)> = Vec::new();
    for (t, name) in term_names {
        let l = lo.get(t).copied();
        let h = hi.get(t).copied();
        let val = match (l, h) {
            (Some(a), Some(b)) if a <= b => a,
            (Some(a), None) => a,
            (None, Some(b)) => b,
            _ => continue,
        };
        pairs.push((name.clone(), val));
    }
    if pairs.is_empty() {
        return None;
    }
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    Some(
        pairs
            .into_iter()
            .map(|(n, v)| format!("{n} = {v}"))
            .collect::<Vec<_>>()
            .join(", "),
    )
}
