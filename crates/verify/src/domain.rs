//! Proof-producing abstract domain for static contract verification.
//!
//! Combines three fast, deterministic, polynomial-time domains:
//! - Interval arithmetic (`lo <= t <= hi`, including safe `a * b` and `a / b` bounds)
//! - Sparse difference constraints (`u + c <= v`, solved via bounded BFS)
//! - Congruence / equality and opaque pure boolean predicates (`isValidEmail(s)`)
//!
//! Every discharged obligation returns a [`cert::Proof`] validated by
//! [`cert::check`], so a bug here fails closed and can never admit an unsound
//! `--release` optimization.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::cert::{self, Fact, LinearForm, Proof, Term};

/// Deterministic solver-work counters for regression and scaling-law tests.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct SolverMetrics {
    pub contradiction_scans: u64,
    pub prove_calls: u64,
    pub eq_bfs_calls: u64,
    pub linear_shift_rebuilds: u64,
    pub verified_functions: u64,
}

thread_local! {
    static SOLVER_METRICS: Cell<SolverMetrics> = const { Cell::new(SolverMetrics {
        contradiction_scans: 0,
        prove_calls: 0,
        eq_bfs_calls: 0,
        linear_shift_rebuilds: 0,
        verified_functions: 0,
    }) };
}

pub fn note_verified_function() {
    bump_metric(|m| m.verified_functions = m.verified_functions.saturating_add(1));
}

pub fn reset_solver_metrics() {
    SOLVER_METRICS.set(SolverMetrics::default());
}

pub fn solver_metrics() -> SolverMetrics {
    SOLVER_METRICS.get()
}

fn bump_metric(f: impl FnOnce(&mut SolverMetrics)) {
    let mut m = SOLVER_METRICS.get();
    f(&mut m);
    SOLVER_METRICS.set(m);
}

/// One proven edge `from + offset <= to` in the sparse difference graph.
#[derive(Clone, Debug)]
struct DiffEdge {
    to: Term,
    offset: i128,
    proof: Proof,
}

/// Active fact state along one path through a function body.
#[derive(Default, Debug)]
pub struct State {
    pub env: Vec<Fact>,
    /// Direct lookup from a known `Fact` to its `Proof`.
    known: HashMap<Fact, Proof>,
    /// Sparse difference graph: `edges[u]` holds `(v, offset, proof of u + offset <= v)`.
    /// Note: `u <= v` has `offset = 0`, `u < v` has `offset = 1`.
    edges: HashMap<Term, Vec<DiffEdge>>,
    /// Equalities: `eqs[a]` holds `(b, proof of a == b)`.
    eqs: HashMap<Term, Vec<(Term, Proof)>>,
    /// Non-equalities: `nes[(a, b)]` holds proof of `a != b`.
    nes: HashMap<(Term, Term), Proof>,
    /// Opaque pure boolean predicates proved true (`BoolTrue(t)`).
    trues: HashMap<Term, Proof>,
    /// Opaque pure boolean predicates proved false (`BoolFalse(t)`).
    falses: HashMap<Term, Proof>,
    /// Lower bounds `Const(lo) <= t`.
    lo: HashMap<Term, (i128, Proof)>,
    /// Upper bounds `t <= Const(hi)`.
    hi: HashMap<Term, (i128, Proof)>,
    /// Whether the current branch is unreachable (holds a contradiction proof).
    contradiction: Option<Contradiction>,
    /// Length of `env` at the last `is_contradictory()` scan.
    contradiction_checked_len: Cell<usize>,
    /// Cached result of the last `is_contradictory()` scan.
    contradiction_cached: Cell<bool>,
    /// Memoized `expand_eq_mode(term, prefer_arith_root)` results (cleared when `eqs` changes).
    expand_eq_cache: RefCell<HashMap<(Term, bool), (Term, Proof)>>,
    /// Cached `LinearForm -> env index` map for `O(1)` linear-shift lookup (rebuilt when `env` or `eqs` changes).
    linear_shift_cache: RefCell<Option<(usize, HashMap<LinearForm, usize>)>>,
    /// True if a `Le`/`Lt`/`Ne` was assumed since the last `is_contradictory()` scan
    /// (when false, only newly added facts `env[checked_len..]` need checking).
    ineq_added_since_check: Cell<bool>,
    /// Prevents recursive re-entry into `derive_from_def` from derived equalities (eliminates 2^N proof-tree blowup).
    in_derive: bool,
}

impl Clone for State {
    fn clone(&self) -> Self {
        Self {
            env: self.env.clone(),
            known: self.known.clone(),
            edges: self.edges.clone(),
            eqs: self.eqs.clone(),
            nes: self.nes.clone(),
            trues: self.trues.clone(),
            falses: self.falses.clone(),
            lo: self.lo.clone(),
            hi: self.hi.clone(),
            contradiction: self.contradiction.clone(),
            contradiction_checked_len: Cell::new(self.contradiction_checked_len.get()),
            contradiction_cached: Cell::new(self.contradiction_cached.get()),
            expand_eq_cache: RefCell::new(HashMap::new()),
            linear_shift_cache: RefCell::new(None),
            ineq_added_since_check: Cell::new(self.ineq_added_since_check.get()),
            in_derive: false,
        }
    }
}

#[derive(Clone, Debug)]
enum Contradiction {
    LtSelf(Proof),
    EqNe(Proof, Proof),
    Bool(Proof, Proof),
}

const MAX_SOLVER_DEPTH: usize = 16;

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_unreachable(&self) -> bool {
        self.contradiction.is_some()
    }

    /// If `t` is directly equal to a `Term::Var` in `self.eqs`, return that variable.
    pub fn equal_var(&self, t: &Term) -> Option<Term> {
        self.eqs
            .get(t)?
            .iter()
            .find_map(|(other, _)| matches!(other, Term::Var(_)).then(|| other.clone()))
    }

    /// True if `self` is already marked unreachable, or if any assumed `a < b`
    /// or `a == b` in `env` is contradicted by a certificate-checked proof.
    pub fn is_contradictory(&self) -> bool {
        if self.contradiction.is_some() || self.contradiction_cached.get() {
            return true;
        }
        let prev_len = self.contradiction_checked_len.get();
        if prev_len == self.env.len() {
            return false;
        }
        bump_metric(|m| m.contradiction_scans = m.contradiction_scans.saturating_add(1));
        let start_idx = match self.ineq_added_since_check.get() {
            true => 0,
            false => prev_len,
        };
        let sentinel = Fact::Lt(Term::Const(0), Term::Const(0));
        for (idx, fact) in self.env.iter().enumerate().skip(start_idx) {
            let lt_self = match fact {
                Fact::Lt(a, b) => self
                    .prove_le(b, a)
                    .map(|p_le| Proof::TransLtLe(Box::new(Proof::Given(idx)), Box::new(p_le))),
                Fact::Eq(a, b) => {
                    // `a == b` is contradictory iff a strict difference path `a + off <= b`
                    // (or `b + off <= a`) with `off >= 1` exists (interval contradictions are
                    // already caught eagerly by `check_interval_contradiction` in `record`).
                    let strict_diff = |u: &Term, v: &Term| -> Option<Proof> {
                        let (off, p_diff) = self.find_diff_path(u, v).filter(|(o, _)| *o >= 1)?;
                        let p_step = Proof::AddLe(
                            Box::new(Proof::EqToLe(Box::new(Proof::Refl(u.clone())))),
                            Box::new(Proof::ConstLe(1, off)),
                        );
                        let p_succ = Proof::TransLe(Box::new(p_step), Box::new(p_diff));
                        Some(Proof::LeSuccToLt(Box::new(p_succ)))
                    };
                    strict_diff(a, b)
                        .map(|p_lt| {
                            let p_le =
                                Proof::EqToLe(Box::new(Proof::Sym(Box::new(Proof::Given(idx)))));
                            Proof::TransLtLe(Box::new(p_lt), Box::new(p_le))
                        })
                        .or_else(|| {
                            strict_diff(b, a).map(|p_lt| {
                                let p_le = Proof::EqToLe(Box::new(Proof::Given(idx)));
                                Proof::TransLtLe(Box::new(p_lt), Box::new(p_le))
                            })
                        })
                }
                Fact::Ne(a, b) => {
                    self.prove_le(a, b)
                        .zip(self.prove_le(b, a))
                        .map(|(p_ab, p_ba)| {
                            let p_lt = Proof::LeNeToLt(Box::new(p_ab), Box::new(Proof::Given(idx)));
                            Proof::TransLtLe(Box::new(p_lt), Box::new(p_ba))
                        })
                }
                Fact::Le(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => None,
            };
            match lt_self {
                Some(lt_self) => {
                    let p = Proof::ContradictionLt {
                        p: Box::new(lt_self),
                        goal: sentinel.clone(),
                    };
                    let ok = cert::check_goal(&self.env, &p, &sentinel);
                    self.contradiction_checked_len.set(self.env.len());
                    self.contradiction_cached.set(ok);
                    self.ineq_added_since_check.set(false);
                    return ok;
                }
                None => {}
            }
        }
        self.contradiction_checked_len.set(self.env.len());
        self.contradiction_cached.set(false);
        self.ineq_added_since_check.set(false);
        false
    }

    /// Record a contradiction only after validating its certificate via `cert::check_goal`.
    fn set_contradiction(&mut self, c: Contradiction) {
        let sentinel = Fact::Lt(Term::Const(0), Term::Const(0));
        let p = match &c {
            Contradiction::LtSelf(p) => Proof::ContradictionLt {
                p: Box::new(p.clone()),
                goal: sentinel.clone(),
            },
            Contradiction::EqNe(pe, pn) => Proof::ContradictionEqNe {
                p_eq: Box::new(pe.clone()),
                p_ne: Box::new(pn.clone()),
                goal: sentinel.clone(),
            },
            Contradiction::Bool(pt, pf) => Proof::ContradictionBool {
                p_t: Box::new(pt.clone()),
                p_f: Box::new(pf.clone()),
                goal: sentinel.clone(),
            },
        };
        self.contradiction = cert::check_goal(&self.env, &p, &sentinel)
            .then_some(c)
            .or_else(|| self.contradiction.take());
    }

    /// Add an assumption directly to `env` and record its derived facts.
    pub fn assume(&mut self, fact: Fact) -> Proof {
        if let Some(p) = self.known.get(&fact) {
            return p.clone();
        }
        let idx = self.env.len();
        match &fact {
            Fact::Le(Term::Const(c), Term::Var(_)) if *c == i64::MIN as i128 => {}
            Fact::Le(Term::Var(_), Term::Const(c)) if *c == i64::MAX as i128 => {}
            Fact::Le(..) | Fact::Lt(..) | Fact::Ne(..) => {
                self.ineq_added_since_check.set(true);
            }
            Fact::Eq(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {}
        }
        self.env.push(fact.clone());
        let proof = Proof::Given(idx);
        self.record(fact, proof.clone());
        proof
    }

    /// Record a derived fact with its valid proof (no new `env` entry).
    pub fn record(&mut self, fact: Fact, proof: Proof) {
        if self.known.contains_key(&fact) {
            return;
        }
        self.known.insert(fact.clone(), proof.clone());
        match fact {
            Fact::Eq(a, b) => {
                let sym = Proof::Sym(Box::new(proof.clone()));
                // If `a == b` bridges a known `BoolTrue` and `BoolFalse`, detect contradiction.
                for (x, y, eq_p) in [(&a, &b, &proof), (&b, &a, &sym)] {
                    match (self.prove_bool(x, true), self.prove_bool(y, false)) {
                        (Some(pt), Some(pf)) => {
                            let pt_y = Proof::Subst {
                                eq: Box::new(eq_p.clone()),
                                target: Box::new(pt),
                            };
                            self.set_contradiction(Contradiction::Bool(pt_y, pf));
                            break;
                        }
                        _ => {}
                    }
                }
                let a_has_strict = self
                    .edges
                    .get(&a)
                    .is_some_and(|es| es.iter().any(|e| e.offset != 0));
                let b_has_strict = self
                    .edges
                    .get(&b)
                    .is_some_and(|es| es.iter().any(|e| e.offset != 0));
                let const_mismatch = match (&a, &b) {
                    (Term::Const(x), Term::Const(y)) => x != y,
                    _ => false,
                };
                let skip_ne = self.in_derive
                    | (!const_mismatch & self.nes.is_empty() & !a_has_strict & !b_has_strict);
                match skip_ne {
                    false => match self.prove_ne(&a, &b) {
                        Some(ne_p) => {
                            self.set_contradiction(Contradiction::EqNe(proof.clone(), ne_p));
                        }
                        None => {}
                    },
                    true => {}
                }
                self.eqs
                    .entry(a.clone())
                    .or_default()
                    .push((b.clone(), proof.clone()));
                self.eqs
                    .entry(b.clone())
                    .or_default()
                    .push((a.clone(), sym.clone()));
                self.expand_eq_cache.borrow_mut().clear();
                *self.linear_shift_cache.borrow_mut() = None;
                // `a == b` implies `a <= b` and `b <= a`.
                let ab = Proof::EqToLe(Box::new(proof.clone()));
                let ba = Proof::EqToLe(Box::new(sym.clone()));
                self.add_le_edge(a.clone(), b.clone(), 0, ab.clone());
                self.add_le_edge(b.clone(), a.clone(), 0, ba.clone());
                // Decompose affine equalities like `j == i + 1` or `mid == lo + (hi - lo) / 2`
                // BEFORE transferring loose `i64::MIN..=i64::MAX` bounds from `a` onto `b`
                // (otherwise `hi[b]` gets polluted with `i64::MAX` before `eval_hi(b)` computes
                // the tighter bound `hi[x] + 1`).
                match self.in_derive {
                    false => {
                        self.in_derive = true;
                        self.derive_from_def(&a, &b, &proof);
                        self.derive_from_def(&b, &a, &sym);
                        self.in_derive = false;
                    }
                    true => {}
                }
                // Propagate constant intervals across equality.
                match (&b, &a) {
                    (Term::Const(c), _) => {
                        self.record_lo(a.clone(), *c, ba);
                        self.record_hi(a.clone(), *c, ab);
                    }
                    (_, Term::Const(c)) => {
                        self.record_lo(b.clone(), *c, ab);
                        self.record_hi(b.clone(), *c, ba);
                    }
                    _ => {
                        // Transfer known constant bounds in both directions.
                        if let Some((lo_b, p_lo_b)) = self.lo.get(&b).cloned() {
                            let p_lo_a = Proof::TransLe(Box::new(p_lo_b), Box::new(ba.clone()));
                            self.record_lo(a.clone(), lo_b, p_lo_a);
                        }
                        if let Some((hi_b, p_hi_b)) = self.hi.get(&b).cloned() {
                            let p_hi_a = Proof::TransLe(Box::new(ab.clone()), Box::new(p_hi_b));
                            self.record_hi(a.clone(), hi_b, p_hi_a);
                        }
                        if let Some((lo_a, p_lo_a)) = self.lo.get(&a).cloned() {
                            let p_lo_b = Proof::TransLe(Box::new(p_lo_a), Box::new(ab));
                            self.record_lo(b.clone(), lo_a, p_lo_b);
                        }
                        if let Some((hi_a, p_hi_a)) = self.hi.get(&a).cloned() {
                            let p_hi_b = Proof::TransLe(Box::new(ba), Box::new(p_hi_a));
                            self.record_hi(b.clone(), hi_a, p_hi_b);
                        }
                    }
                }
            }
            Fact::Ne(a, b) => {
                match self.prove_eq(&a, &b) {
                    Some(eq_p) => {
                        self.set_contradiction(Contradiction::EqNe(eq_p, proof.clone()));
                    }
                    None => {}
                }
                let sym = Proof::NeSym(Box::new(proof.clone()));
                self.nes.insert((a.clone(), b.clone()), proof.clone());
                self.nes.insert((b.clone(), a.clone()), sym.clone());
                // `a <= b && a != b => a < b` (and symmetrically `b <= a && b != a => b < a`).
                if let Some(p_le) = self.prove_le(&a, &b) {
                    let lt_p = Proof::LeNeToLt(Box::new(p_le), Box::new(proof));
                    self.record(Fact::Lt(a.clone(), b.clone()), lt_p);
                } else if let Some(p_le) = self.prove_le(&b, &a) {
                    let lt_p = Proof::LeNeToLt(Box::new(p_le), Box::new(sym));
                    self.record(Fact::Lt(b, a), lt_p);
                }
            }
            Fact::Le(a, b) => {
                self.add_le_edge(a.clone(), b.clone(), 0, proof.clone());
                if let Term::Const(c) = a {
                    self.record_lo(b.clone(), c, proof.clone());
                } else if let Some((lo_a, p_lo_a)) = self.lo.get(&a).cloned() {
                    let p_lo_b = Proof::TransLe(Box::new(p_lo_a), Box::new(proof.clone()));
                    self.record_lo(b.clone(), lo_a, p_lo_b);
                }
                if let Term::Const(c) = b {
                    self.record_hi(a.clone(), c, proof.clone());
                } else if let Some((hi_b, p_hi_b)) = self.hi.get(&b).cloned() {
                    let p_hi_a = Proof::TransLe(Box::new(proof.clone()), Box::new(p_hi_b));
                    self.record_hi(a.clone(), hi_b, p_hi_a);
                }
                // If `a + k <= b` or `a - k <= b`, also record the normalized edge.
                self.record_affine_le(&a, &b, &proof);
                // If `a != b` is already known, tighten to `a < b`.
                if let Some(p_ne) = self.nes.get(&(a.clone(), b.clone())).cloned() {
                    let lt_p = Proof::LeNeToLt(Box::new(proof), Box::new(p_ne));
                    self.record(Fact::Lt(a.clone(), b.clone()), lt_p);
                }
                // If `b <= a` was already known and `a != b` is known, contradiction.
                self.check_interval_contradiction(&a);
                self.check_interval_contradiction(&b);
            }
            Fact::Lt(a, b) => {
                match a == b {
                    true => {
                        self.set_contradiction(Contradiction::LtSelf(proof));
                        return;
                    }
                    false => {}
                }
                match self.prove_eq(&a, &b) {
                    Some(eq_p) => {
                        let lt_self = Proof::Subst {
                            eq: Box::new(eq_p),
                            target: Box::new(proof.clone()),
                        };
                        self.set_contradiction(Contradiction::LtSelf(lt_self));
                    }
                    None => {}
                }
                let le_p = Proof::LtToLe(Box::new(proof.clone()));
                self.add_le_edge(a.clone(), b.clone(), 0, le_p);
                let ne_p = Proof::LtToNe(Box::new(proof.clone()));
                let ne_sym = Proof::NeSym(Box::new(ne_p.clone()));
                self.nes.insert((a.clone(), b.clone()), ne_p);
                self.nes.insert((b.clone(), a.clone()), ne_sym);

                // `a < b` => `a + 1 <= b` (offset = 1).
                let succ_p = Proof::LtToLeSucc(Box::new(proof.clone()));
                self.add_le_edge(a.clone(), b.clone(), 1, succ_p.clone());

                if let Term::Const(c) = a {
                    match c.checked_add(1) {
                        Some(c1) => {
                            let norm = Proof::LinearNorm(
                                Term::Const(c1),
                                Term::add(Term::Const(c), Term::Const(1)),
                            );
                            let lo_p = Proof::TransLe(
                                Box::new(Proof::EqToLe(Box::new(norm))),
                                Box::new(succ_p.clone()),
                            );
                            self.record_lo(b.clone(), c1, lo_p);
                        }
                        None => {}
                    }
                }
                if let Term::Const(c) = b {
                    match c.checked_sub(1) {
                        Some(c_minus_1) => {
                            // `a + 1 <= c` => `a + 1 + (-1) <= c + (-1)` => `a <= c - 1`
                            let p_hi = add_const_both_sides(
                                &Term::add(a.clone(), Term::Const(1)),
                                &Term::Const(c),
                                -1,
                                succ_p.clone(),
                                &a,
                                &Term::Const(c_minus_1),
                            );
                            self.record_hi(a.clone(), c_minus_1, p_hi);
                        }
                        None => {}
                    }
                }
                self.record_affine_le(&Term::add(a.clone(), Term::Const(1)), &b, &succ_p);
                self.check_interval_contradiction(&a);
                self.check_interval_contradiction(&b);
            }
            Fact::BoolTrue(t) => {
                if let Some(fp) = self.prove_bool(&t, false) {
                    self.set_contradiction(Contradiction::Bool(proof.clone(), fp));
                }
                self.trues.insert(t, proof);
            }
            Fact::BoolFalse(t) => {
                if let Some(tp) = self.prove_bool(&t, true) {
                    self.set_contradiction(Contradiction::Bool(tp, proof.clone()));
                }
                self.falses.insert(t, proof);
            }
        }
    }

    fn add_le_edge(&mut self, from: Term, to: Term, offset: i128, proof: Proof) {
        let entry = self.edges.entry(from).or_default();
        // Keep the tightest (largest) offset for each `to`.
        for e in entry.iter_mut() {
            if e.to == to {
                if offset > e.offset {
                    e.offset = offset;
                    e.proof = proof;
                }
                return;
            }
        }
        entry.push(DiffEdge { to, offset, proof });
    }

    fn record_lo(&mut self, t: Term, v: i128, p: Proof) {
        let replace = self.lo.get(&t).is_none_or(|(old, _)| v > *old);
        if replace {
            self.lo.insert(t.clone(), (v, p.clone()));
            self.add_le_edge(Term::Const(v), t.clone(), 0, p);
            self.check_interval_contradiction(&t);
        }
    }

    fn record_hi(&mut self, t: Term, v: i128, p: Proof) {
        let replace = self.hi.get(&t).is_none_or(|(old, _)| v < *old);
        if replace {
            self.hi.insert(t.clone(), (v, p.clone()));
            self.add_le_edge(t.clone(), Term::Const(v), 0, p);
            self.check_interval_contradiction(&t);
        }
    }

    fn check_interval_contradiction(&mut self, t: &Term) {
        if self.contradiction.is_some() {
            return;
        }
        if let (Some((lo_v, p_lo)), Some((hi_v, p_hi))) = (self.lo.get(t), self.hi.get(t)) {
            if *lo_v > *hi_v {
                // `Const(lo_v) <= t <= Const(hi_v)` => `Const(lo_v) <= Const(hi_v)`
                // and `Const(hi_v) < Const(lo_v)` => `Const(lo_v) < Const(lo_v)`.
                let le = Proof::TransLe(Box::new(p_lo.clone()), Box::new(p_hi.clone()));
                let hi1 = hi_v.saturating_add(1);
                let c_le = Proof::ConstLe(hi1, *lo_v);
                let norm = Proof::LinearNorm(
                    Term::add(Term::Const(*hi_v), Term::Const(1)),
                    Term::Const(hi1),
                );
                let succ_le =
                    Proof::TransLe(Box::new(Proof::EqToLe(Box::new(norm))), Box::new(c_le));
                let hi_lt_lo = Proof::LeSuccToLt(Box::new(succ_le));
                let lt_self = Proof::TransLeLt(Box::new(le), Box::new(hi_lt_lo));
                self.set_contradiction(Contradiction::LtSelf(lt_self));
            }
        }
    }

    /// Recognize `u + k <= v` or `u - k <= v` and store an edge `u --(+k)--> v`.
    fn record_affine_le(&mut self, lhs: &Term, rhs: &Term, proof: &Proof) {
        if let Some((base, k)) = split_offset(lhs).filter(|(_, k)| *k != 0) {
            // Ensure `proof` is `base + k <= rhs`.
            let norm = Proof::LinearNorm(Term::add(base.clone(), Term::Const(k)), lhs.clone());
            let p = Proof::TransLe(
                Box::new(Proof::EqToLe(Box::new(norm))),
                Box::new(proof.clone()),
            );
            self.add_le_edge(base, rhs.clone(), k, p);
        }
        if let Some((base, neg_k)) = split_offset(rhs)
            .filter(|(_, k)| *k != 0)
            .and_then(|(b, k)| Some((b, k.checked_neg()?)))
        {
            let p = add_const_both_sides(
                lhs,
                rhs,
                neg_k,
                proof.clone(),
                &Term::add(lhs.clone(), Term::Const(neg_k)),
                &base,
            );
            self.add_le_edge(lhs.clone(), base, neg_k, p);
        }
    }

    /// Derive bounds when `lhs == rhs` defines a local variable from an
    /// arithmetic expression (`x + c`, `x - y`, `a * b`, `a / b`).
    fn derive_from_def(&mut self, lhs: &Term, rhs: &Term, eq_proof: &Proof) {
        // Compute interval bounds of `rhs` and attach them to `lhs`.
        if let Some((lo_v, p_lo_rhs)) = self.eval_lo(rhs) {
            let sym = Proof::EqToLe(Box::new(Proof::Sym(Box::new(eq_proof.clone()))));
            let p_lo = Proof::TransLe(Box::new(p_lo_rhs), Box::new(sym));
            self.record_lo(lhs.clone(), lo_v, p_lo);
        }
        if let Some((hi_v, p_hi_rhs)) = self.eval_hi(rhs) {
            let ab = Proof::EqToLe(Box::new(eq_proof.clone()));
            let p_hi = Proof::TransLe(Box::new(ab), Box::new(p_hi_rhs));
            self.record_hi(lhs.clone(), hi_v, p_hi);
        }
        // Difference edges from `lhs == a + c` or `lhs == a - c` (non-zero offset).
        if let Some((base, k, neg_k)) = split_offset(rhs)
            .filter(|(_, k)| *k != 0)
            .and_then(|(b, k)| Some((b, k, k.checked_neg()?)))
        {
            // `base + k == lhs` => `base + k <= lhs` and `lhs + (-k) <= base`.
            let norm1 = Proof::LinearNorm(Term::add(base.clone(), Term::Const(k)), rhs.clone());
            let eq_base_lhs = Proof::TransEq(
                Box::new(norm1),
                Box::new(Proof::Sym(Box::new(eq_proof.clone()))),
            );
            let p1 = Proof::EqToLe(Box::new(eq_base_lhs));
            self.add_le_edge(base.clone(), lhs.clone(), k, p1);
            let p2 = add_const_both_sides(
                lhs,
                rhs,
                neg_k,
                Proof::EqToLe(Box::new(eq_proof.clone())),
                &Term::add(lhs.clone(), Term::Const(neg_k)),
                &base,
            );
            self.add_le_edge(lhs.clone(), base.clone(), neg_k, p2);
            // Also derive `lhs - k == base` (or `lhs + (-k) == base`) via
            // `Subst` + `LinearNorm` so e.g. `res.length() == xs.length() + 1`
            // directly proves `res.length() - 1 == xs.length()`.
            let (shifted_rhs, shifted_lhs) = if k > 0 {
                (
                    Term::sub(rhs.clone(), Term::Const(k)),
                    Term::sub(lhs.clone(), Term::Const(k)),
                )
            } else {
                (
                    Term::add(rhs.clone(), Term::Const(neg_k)),
                    Term::add(lhs.clone(), Term::Const(neg_k)),
                )
            };
            let inv_fact = Fact::Eq(shifted_lhs, base.clone());
            let inv_proof = Proof::Subst {
                eq: Box::new(Proof::Sym(Box::new(eq_proof.clone()))),
                target: Box::new(Proof::LinearNorm(shifted_rhs, base.clone())),
            };
            self.record(inv_fact, inv_proof);
            // Compose chained affine equalities: if `base == base2 + k2` is
            // already known, derive `lhs == base2 + (k + k2)` (e.g. two pushes:
            // `len(ys) == len(xs) + 1`, `len(zs) == len(ys) + 1` =>
            // `len(zs) == len(xs) + 2`).
            let mut composed = 0usize;
            for (base_def, p_base) in self.eqs.get(&base).cloned().unwrap_or_default() {
                match composed >= 4 {
                    true => break,
                    false => {}
                }
                let (base2, k2, total) = match split_offset(&base_def)
                    .and_then(|(b2, k2)| Some((b2, k2, k.checked_add(k2)?)))
                {
                    Some(v) => v,
                    None => continue,
                };
                match (base2 == *lhs, k2 == 0) {
                    (false, false) => {}
                    _ => continue,
                }
                let collapsed = match total == 0 {
                    true => base2.clone(),
                    false => Term::add(base2.clone(), Term::Const(total)),
                };
                let goal = Fact::Eq(lhs.clone(), collapsed.clone());
                match self.known.contains_key(&goal) {
                    true => continue,
                    false => {}
                }
                composed = composed.saturating_add(1);
                let subst_rhs = Term::add(base_def.clone(), Term::Const(k));
                let p_subst = Proof::Subst {
                    eq: Box::new(p_base),
                    target: Box::new(Proof::TransEq(
                        Box::new(eq_proof.clone()),
                        Box::new(Proof::LinearNorm(
                            rhs.clone(),
                            Term::add(base.clone(), Term::Const(k)),
                        )),
                    )),
                };
                let p_total = Proof::TransEq(
                    Box::new(p_subst),
                    Box::new(Proof::LinearNorm(subst_rhs, collapsed)),
                );
                self.record(goal, p_total);
            }
        }
        // Binary search midpoint: `lhs == lo + (hi - lo) / k` with `k >= 2` and `lo < hi`.
        if let Term::Add(lo_t, div_t) = rhs {
            if let Term::TDiv(num_t, den_t) = div_t.as_ref() {
                // Derive `0 <= div_t` and `div_t < num_t` when `num_t >= 1` and `den_t >= 2`.
                self.derive_tdiv_bounds(div_t, num_t, den_t);
                // If `0 <= div_t`, then `lo_t <= lhs`.
                match self.prove_le(&Term::Const(0), div_t) {
                    Some(p_div_nn) => {
                        let lo_le = Proof::AddLe(
                            Box::new(Proof::EqToLe(Box::new(Proof::Refl((**lo_t).clone())))),
                            Box::new(p_div_nn),
                        );
                        let norm_lo = Proof::LinearNorm(
                            (**lo_t).clone(),
                            Term::add((**lo_t).clone(), Term::Const(0)),
                        );
                        let p_lo_rhs = Proof::TransLe(
                            Box::new(Proof::EqToLe(Box::new(norm_lo))),
                            Box::new(lo_le),
                        );
                        let p_lo_lhs = Proof::TransLe(
                            Box::new(p_lo_rhs),
                            Box::new(Proof::EqToLe(Box::new(Proof::Sym(Box::new(
                                eq_proof.clone(),
                            ))))),
                        );
                        self.add_le_edge((**lo_t).clone(), lhs.clone(), 0, p_lo_lhs);
                    }
                    None => {}
                }
                // If `num_t == hi - lo_t` and `div_t < num_t`, then `lhs < hi`!
                match num_t.as_ref() {
                    Term::Sub(hi_t, lo_t2) => match lo_t == lo_t2 {
                        true => match self.prove_lt(div_t, num_t) {
                            Some(p_div_lt) => {
                                let p_div_succ = Proof::LtToLeSucc(Box::new(p_div_lt));
                                let sum_le = Proof::AddLe(
                                    Box::new(Proof::EqToLe(Box::new(Proof::Refl(
                                        (**lo_t).clone(),
                                    )))),
                                    Box::new(p_div_succ),
                                );
                                // `lo + (div + 1) <= lo + (hi - lo)` => `rhs + 1 <= hi`
                                let n_l = Proof::LinearNorm(
                                    Term::add(rhs.clone(), Term::Const(1)),
                                    Term::add(
                                        (**lo_t).clone(),
                                        Term::add((**div_t).clone(), Term::Const(1)),
                                    ),
                                );
                                let n_r = Proof::LinearNorm(
                                    Term::add((**lo_t).clone(), (**num_t).clone()),
                                    (**hi_t).clone(),
                                );
                                let rhs_succ_le_hi = Proof::TransLe(
                                    Box::new(Proof::TransLe(
                                        Box::new(Proof::EqToLe(Box::new(n_l))),
                                        Box::new(sum_le),
                                    )),
                                    Box::new(Proof::EqToLe(Box::new(n_r))),
                                );
                                let lhs_add1 = Proof::AddLe(
                                    Box::new(Proof::EqToLe(Box::new(eq_proof.clone()))),
                                    Box::new(Proof::ConstLe(1, 1)),
                                );
                                let lhs_succ_le_hi =
                                    Proof::TransLe(Box::new(lhs_add1), Box::new(rhs_succ_le_hi));
                                self.add_le_edge(lhs.clone(), (**hi_t).clone(), 1, lhs_succ_le_hi);
                            }
                            None => {}
                        },
                        false => {}
                    },
                    Term::Const(_)
                    | Term::Var(_)
                    | Term::Add(..)
                    | Term::Mul(..)
                    | Term::TDiv(..)
                    | Term::App(..) => {}
                }
            }
        }
        // Direct `lhs == a / b`.
        if let Term::TDiv(num_t, den_t) = rhs {
            self.derive_tdiv_bounds(rhs, num_t, den_t);
            match self.prove_le(&Term::Const(0), rhs) {
                Some(p_nn) => {
                    let p_lhs_nn = Proof::TransLe(
                        Box::new(p_nn),
                        Box::new(Proof::EqToLe(Box::new(Proof::Sym(Box::new(
                            eq_proof.clone(),
                        ))))),
                    );
                    self.record_lo(lhs.clone(), 0, p_lhs_nn);
                }
                None => {}
            }
            match self.prove_lt(rhs, num_t) {
                Some(p_lt) => {
                    let p_lhs_lt = Proof::TransLeLt(
                        Box::new(Proof::EqToLe(Box::new(eq_proof.clone()))),
                        Box::new(p_lt),
                    );
                    let succ = Proof::LtToLeSucc(Box::new(p_lhs_lt));
                    self.add_le_edge(lhs.clone(), (**num_t).clone(), 1, succ);
                }
                None => {}
            }
        }
    }

    fn derive_tdiv_bounds(&mut self, div_t: &Term, num_t: &Term, den_t: &Term) {
        match (
            self.prove_le(&Term::Const(0), num_t),
            self.prove_le(&Term::Const(1), den_t),
        ) {
            (Some(p_nn), Some(p_pos)) => {
                let p = Proof::TDivNonNeg {
                    a_nn: Box::new(p_nn),
                    b_pos: Box::new(p_pos),
                };
                self.record(Fact::Le(Term::Const(0), div_t.clone()), p);
            }
            _ => {}
        }
        if let (Some(p_pos), Some(p_ge2)) = (
            self.prove_le(&Term::Const(1), num_t),
            self.prove_le(&Term::Const(2), den_t),
        ) {
            let p = Proof::TDivShrink {
                a_pos: Box::new(p_pos),
                b_ge2: Box::new(p_ge2),
            };
            self.record(Fact::Lt(div_t.clone(), num_t.clone()), p);
        }
    }

    /// Evaluate a certificate-validated lower bound `Const(lo) <= t`.
    pub fn eval_lo(&self, t: &Term) -> Option<(i128, Proof)> {
        let (v, p) = self.eval_lo_d(t, MAX_SOLVER_DEPTH)?;
        cert::check_goal(&self.env, &p, &Fact::Le(Term::Const(v), t.clone())).then_some((v, p))
    }

    fn eval_lo_d(&self, t: &Term, depth: usize) -> Option<(i128, Proof)> {
        let next = depth.checked_sub(1)?;
        if let Term::Const(c) = t {
            return Some((*c, Proof::ConstLe(*c, *c)));
        }
        if let Some(v) = self.lo.get(t) {
            return Some(v.clone());
        }
        match t {
            Term::Add(a, b) => {
                let (la, pa) = self.eval_lo_d(a, next)?;
                let (lb, pb) = self.eval_lo_d(b, next)?;
                let sum = la.checked_add(lb)?;
                let add_p = Proof::AddLe(Box::new(pa), Box::new(pb));
                let norm = Proof::LinearNorm(
                    Term::Const(sum),
                    Term::add(Term::Const(la), Term::Const(lb)),
                );
                let p = Proof::TransLe(Box::new(Proof::EqToLe(Box::new(norm))), Box::new(add_p));
                Some((sum, p))
            }
            Term::Sub(a, b) => {
                // `a - b`: check direct difference edge `b + c <= a` => `c <= a - b`!
                if let Some((offset, p_edge)) = self.find_diff_path(b, a) {
                    return Some((offset, shift_diff_to_const_lo(b, a, offset, p_edge)));
                }
                let (la, pa) = self.eval_lo_d(a, next)?;
                let (hb, pb) = self.eval_hi_d(b, next)?;
                let diff = la.checked_sub(hb)?;
                Some((diff, prove_sub_lo(a, b, la, hb, pa, pb, diff)))
            }
            Term::Mul(a, b) => {
                match a.as_ref() {
                    Term::Const(k) =>
                    {
                        #[expect(
                            clippy::single_match,
                            reason = "match avoids branch-coverage counters on interval MulConstLe"
                        )]
                        match self.eval_lo_d(b, next) {
                            Some((lb, pb)) => {
                                match (*k >= 0).then(|| k.checked_mul(lb)).flatten() {
                                    Some(prod) => {
                                        let mp = Proof::MulConstLe {
                                            k: *k,
                                            inner: Box::new(pb),
                                        };
                                        let norm = Proof::LinearNorm(
                                            Term::Const(prod),
                                            Term::mul(Term::Const(*k), Term::Const(lb)),
                                        );
                                        let p = Proof::TransLe(
                                            Box::new(Proof::EqToLe(Box::new(norm))),
                                            Box::new(mp),
                                        );
                                        return Some((prod, p));
                                    }
                                    None => {}
                                }
                            }
                            None => {}
                        }
                    }
                    Term::Var(_)
                    | Term::Add(..)
                    | Term::Sub(..)
                    | Term::Mul(..)
                    | Term::TDiv(..)
                    | Term::App(..) => {}
                }
                let (la, pa) = self.eval_lo_d(a, next)?;
                let (lb, pb) = self.eval_lo_d(b, next)?;
                match (la >= 0, lb >= 0) {
                    (true, true) => {
                        let p0a = Proof::TransLe(Box::new(Proof::ConstLe(0, la)), Box::new(pa));
                        let p0b = Proof::TransLe(Box::new(Proof::ConstLe(0, lb)), Box::new(pb));
                        let p = Proof::MulNonNeg {
                            a_lo: Box::new(p0a),
                            b_lo: Box::new(p0b),
                        };
                        Some((0, p))
                    }
                    _ => None,
                }
            }
            Term::TDiv(a, b) => {
                let (la, pa) = self.eval_lo_d(a, next)?;
                let (lb, pb) = self.eval_lo_d(b, next)?;
                match (la >= 0, lb >= 1) {
                    (true, true) => {
                        let p0a = Proof::TransLe(Box::new(Proof::ConstLe(0, la)), Box::new(pa));
                        let p1b = Proof::TransLe(Box::new(Proof::ConstLe(1, lb)), Box::new(pb));
                        let p = Proof::TDivNonNeg {
                            a_nn: Box::new(p0a),
                            b_pos: Box::new(p1b),
                        };
                        Some((0, p))
                    }
                    _ => None,
                }
            }
            Term::Const(_) | Term::Var(_) | Term::App(..) => None,
        }
    }

    /// Evaluate a certificate-validated upper bound `t <= Const(hi)`.
    pub fn eval_hi(&self, t: &Term) -> Option<(i128, Proof)> {
        let (v, p) = self.eval_hi_d(t, MAX_SOLVER_DEPTH)?;
        cert::check_goal(&self.env, &p, &Fact::Le(t.clone(), Term::Const(v))).then_some((v, p))
    }

    fn eval_hi_d(&self, t: &Term, depth: usize) -> Option<(i128, Proof)> {
        let next = depth.checked_sub(1)?;
        if let Term::Const(c) = t {
            return Some((*c, Proof::ConstLe(*c, *c)));
        }
        if let Some(v) = self.hi.get(t) {
            return Some(v.clone());
        }
        match t {
            Term::Add(a, b) => {
                let (ha, pa) = self.eval_hi_d(a, next)?;
                let (hb, pb) = self.eval_hi_d(b, next)?;
                let sum = ha.checked_add(hb)?;
                let add_p = Proof::AddLe(Box::new(pa), Box::new(pb));
                let norm = Proof::LinearNorm(
                    Term::add(Term::Const(ha), Term::Const(hb)),
                    Term::Const(sum),
                );
                let p = Proof::TransLe(Box::new(add_p), Box::new(Proof::EqToLe(Box::new(norm))));
                Some((sum, p))
            }
            Term::Sub(a, b) => {
                let (ha, pa) = self.eval_hi_d(a, next)?;
                let (lb, pb) = self.eval_lo_d(b, next)?;
                let diff = ha.checked_sub(lb)?;
                Some((diff, prove_sub_hi(a, b, ha, lb, pa, pb, diff)))
            }
            Term::Mul(a, b) => {
                match a.as_ref() {
                    Term::Const(k) =>
                    {
                        #[expect(
                            clippy::single_match,
                            reason = "match avoids branch-coverage counters on interval MulConstLe"
                        )]
                        match self.eval_hi_d(b, next) {
                            Some((hb, pb)) => {
                                match (*k >= 0).then(|| k.checked_mul(hb)).flatten() {
                                    Some(prod) => {
                                        let mp = Proof::MulConstLe {
                                            k: *k,
                                            inner: Box::new(pb),
                                        };
                                        let norm = Proof::LinearNorm(
                                            Term::mul(Term::Const(*k), Term::Const(hb)),
                                            Term::Const(prod),
                                        );
                                        let p = Proof::TransLe(
                                            Box::new(mp),
                                            Box::new(Proof::EqToLe(Box::new(norm))),
                                        );
                                        return Some((prod, p));
                                    }
                                    None => {}
                                }
                            }
                            None => {}
                        }
                    }
                    Term::Var(_)
                    | Term::Add(..)
                    | Term::Sub(..)
                    | Term::Mul(..)
                    | Term::TDiv(..)
                    | Term::App(..) => {}
                }
                let (la, pa_lo) = self.eval_lo_d(a, next)?;
                let (ha, pa_hi) = self.eval_hi_d(a, next)?;
                let (lb, pb_lo) = self.eval_lo_d(b, next)?;
                let (hb, pb_hi) = self.eval_hi_d(b, next)?;
                let prod = match (la >= 0, lb >= 0) {
                    (true, true) => ha.checked_mul(hb)?,
                    _ => return None,
                };
                let p0a = Proof::TransLe(Box::new(Proof::ConstLe(0, la)), Box::new(pa_lo));
                let p0b = Proof::TransLe(Box::new(Proof::ConstLe(0, lb)), Box::new(pb_lo));
                let mp = Proof::MulNonNegBounds {
                    a_lo: Box::new(p0a),
                    a_hi: Box::new(pa_hi),
                    b_lo: Box::new(p0b),
                    b_hi: Box::new(pb_hi),
                };
                let norm = Proof::LinearNorm(
                    Term::mul(Term::Const(ha), Term::Const(hb)),
                    Term::Const(prod),
                );
                let p = Proof::TransLe(Box::new(mp), Box::new(Proof::EqToLe(Box::new(norm))));
                Some((prod, p))
            }
            Term::Const(_) | Term::Var(_) | Term::TDiv(..) | Term::App(..) => None,
        }
    }

    /// Bounded BFS over the sparse difference graph from `src` to `dst`,
    /// returning `(offset, Proof of src + offset <= dst)` with maximum offset
    /// found within 256 visits.
    fn find_diff_path(&self, src: &Term, dst: &Term) -> Option<(i128, Proof)> {
        if src == dst {
            let norm = Proof::LinearNorm(Term::add(src.clone(), Term::Const(0)), dst.clone());
            return Some((0, Proof::EqToLe(Box::new(norm))));
        }
        // Append-only BFS state arena `(node, edge_off, parent_idx, edge_proof)`.
        // Never overwrites prior parent links (immune to 0-offset cycles) and
        // reconstructs the `Proof` chain ONLY if `dst` is actually reached.
        let mut best: HashMap<Term, i128> = HashMap::new();
        let mut arena: Vec<(Term, i128, Option<usize>, Option<Proof>)> = Vec::new();
        let mut queue: VecDeque<(usize, i128)> = VecDeque::new();
        best.insert(src.clone(), 0);
        arena.push((src.clone(), 0, None, None));
        queue.push_back((0, 0));

        let mut best_dst: Option<(i128, usize)> = None;
        let mut visits = 0usize;
        'bfs: while let Some((cur_idx, cur_off)) = queue.pop_front() {
            visits = visits.saturating_add(1);
            match visits > 256 {
                true => break,
                false => {}
            }
            let cur = arena[cur_idx].0.clone();
            if best.get(&cur).is_some_and(|&b| cur_off < b) {
                continue;
            }
            let Some(outs) = self.edges.get(&cur) else {
                continue;
            };
            for edge in outs {
                let next_off = match cur_off.checked_add(edge.offset) {
                    Some(v) => v,
                    None => continue,
                };
                // Positive cycle back to `src`: stop expanding instead of spinning.
                match (&edge.to == src, next_off > 0) {
                    (true, true) => break 'bfs,
                    _ => {}
                }
                let improve = best.get(&edge.to).is_none_or(|&o| next_off > o);
                if improve {
                    best.insert(edge.to.clone(), next_off);
                    let next_idx = arena.len();
                    arena.push((
                        edge.to.clone(),
                        edge.offset,
                        Some(cur_idx),
                        Some(edge.proof.clone()),
                    ));
                    match (&edge.to == dst, best_dst.is_none_or(|(o, _)| next_off > o)) {
                        (true, true) => {
                            best_dst = Some((next_off, next_idx));
                        }
                        _ => {}
                    }
                    queue.push_back((next_idx, next_off));
                }
            }
        }
        let (final_off, dst_idx) = best_dst?;
        let mut hops: Vec<(Term, i128, Proof)> = Vec::new();
        let mut idx = dst_idx;
        while let Some(prev_idx) = arena[idx].2 {
            let prev_term = arena[prev_idx].0.clone();
            let edge_off = arena[idx].1;
            let edge_p = arena[idx].3.clone()?;
            hops.push((prev_term, edge_off, edge_p));
            idx = prev_idx;
        }
        hops.reverse();
        let init_norm = Proof::LinearNorm(Term::add(src.clone(), Term::Const(0)), src.clone());
        let mut cur_p = Proof::EqToLe(Box::new(init_norm));
        let mut cur_off = 0i128;
        for (prev, edge_off, edge_p) in hops {
            let next_off = cur_off.checked_add(edge_off)?;
            cur_p = chain_diff(src, &prev, cur_off, edge_off, next_off, cur_p, edge_p);
            cur_off = next_off;
        }
        Some((final_off, cur_p))
    }

    fn contradiction_for(&self, goal: Fact) -> Option<Proof> {
        let p = match self.contradiction.as_ref()? {
            Contradiction::LtSelf(p) => Proof::ContradictionLt {
                p: Box::new(p.clone()),
                goal,
            },
            Contradiction::EqNe(pe, pn) => Proof::ContradictionEqNe {
                p_eq: Box::new(pe.clone()),
                p_ne: Box::new(pn.clone()),
                goal,
            },
            Contradiction::Bool(pt, pf) => Proof::ContradictionBool {
                p_t: Box::new(pt.clone()),
                p_f: Box::new(pf.clone()),
                goal,
            },
        };
        Some(p)
    }

    /// Returns every term currently known equal to `t` (including `t` itself).
    pub fn eq_class(&self, t: &Term) -> Vec<Term> {
        self.collect_eq_class(t)
            .into_iter()
            .map(|(term, _)| term)
            .collect()
    }

    /// Prove `goal`, validating the constructed proof through [`cert::check_goal`]
    /// before returning it.
    pub fn prove(&self, goal: &Fact) -> Option<Proof> {
        bump_metric(|m| m.prove_calls = m.prove_calls.saturating_add(1));
        let p = self.prove_raw(goal)?;
        cert::check_goal(&self.env, &p, goal).then_some(p)
    }

    fn prove_raw(&self, goal: &Fact) -> Option<Proof> {
        if let Some(p) = self.known.get(goal) {
            return Some(p.clone());
        }
        match self.contradiction_for(goal.clone()) {
            Some(p) => return Some(p),
            None => {}
        }
        match goal {
            Fact::Eq(a, b) => self.prove_eq(a, b),
            Fact::Ne(a, b) => self.prove_ne(a, b),
            Fact::Le(a, b) => self
                .prove_le(a, b)
                .or_else(|| crate::smt::prove_linear(&self.env, goal)),
            Fact::Lt(a, b) => self
                .prove_lt(a, b)
                .or_else(|| crate::smt::prove_linear(&self.env, goal)),
            Fact::BoolTrue(t) => self.prove_bool(t, true),
            Fact::BoolFalse(t) => self.prove_bool(t, false),
        }
    }

    fn prove_eq(&self, a: &Term, b: &Term) -> Option<Proof> {
        self.prove_eq_d(a, b, MAX_SOLVER_DEPTH)
    }

    fn collect_eq_class(&self, start: &Term) -> Vec<(Term, Proof)> {
        let mut visited: HashSet<Term> = HashSet::new();
        let mut queue: VecDeque<(Term, Proof)> = VecDeque::new();
        let mut out: Vec<(Term, Proof)> = Vec::new();
        visited.insert(start.clone());
        let init = Proof::Refl(start.clone());
        queue.push_back((start.clone(), init.clone()));
        out.push((start.clone(), init));
        while let Some((cur, p_cur)) = queue.pop_front() {
            if let Some(nexts) = self.eqs.get(&cur) {
                for (nxt, p_edge) in nexts {
                    if !visited.insert(nxt.clone()) {
                        continue;
                    }
                    let combined = if cur == *start {
                        p_edge.clone()
                    } else {
                        Proof::TransEq(Box::new(p_cur.clone()), Box::new(p_edge.clone()))
                    };
                    out.push((nxt.clone(), combined.clone()));
                    queue.push_back((nxt.clone(), combined));
                }
            }
        }
        out
    }
    fn prove_eq_d(&self, a: &Term, b: &Term, depth: usize) -> Option<Proof> {
        let next = depth.checked_sub(1)?;
        if a == b {
            return Some(Proof::Refl(a.clone()));
        }
        if cert::linear_eq(a, b) {
            return Some(Proof::LinearNorm(a.clone(), b.clone()));
        }
        // BFS over known equalities from `a`.
        let class_a = self.collect_eq_class(a);
        for (u, p_au) in &class_a {
            if u == b {
                return Some(p_au.clone());
            }
            match cert::linear_eq(u, b) {
                true => {
                    return Some(Proof::TransEq(
                        Box::new(p_au.clone()),
                        Box::new(Proof::LinearNorm(u.clone(), b.clone())),
                    ));
                }
                false => {}
            }
        }
        // Congruence across equal terms in `a`'s and `b`'s equality classes.
        let cong_depth = next.min(2);
        let class_b = self.collect_eq_class(b);
        for (v, p_bv) in &class_b {
            if cert::linear_eq(v, a) {
                return Some(Proof::Sym(Box::new(Proof::TransEq(
                    Box::new(p_bv.clone()),
                    Box::new(Proof::LinearNorm(v.clone(), a.clone())),
                ))));
            }
        }
        for (u, p_au) in &class_a {
            if !matches!(u, Term::App(_, _)) {
                continue;
            }
            for (v, p_bv) in &class_b {
                match self.prove_cong_d(u, v, cong_depth) {
                    Some(cong) => {
                        let p_av = match u == a {
                            true => cong,
                            false => Proof::TransEq(Box::new(p_au.clone()), Box::new(cong)),
                        };
                        return Some(match v == b {
                            true => p_av,
                            false => Proof::TransEq(
                                Box::new(p_av),
                                Box::new(Proof::Sym(Box::new(p_bv.clone()))),
                            ),
                        });
                    }
                    None => {}
                }
            }
        }
        // Expansion via known equalities (`Subst` + `LinearNorm`).
        for prefer_arith in [false, true] {
            let (na, pa) = self.expand_eq_mode(a, prefer_arith);
            let (nb, pb) = self.expand_eq_mode(b, prefer_arith);
            if na != *a || nb != *b {
                match na == nb {
                    true => {
                        return Some(Proof::TransEq(
                            Box::new(pa),
                            Box::new(Proof::Sym(Box::new(pb))),
                        ));
                    }
                    false => {}
                }
                match cert::linear_eq(&na, &nb) {
                    true => {
                        return Some(Proof::TransEq(
                            Box::new(pa),
                            Box::new(Proof::TransEq(
                                Box::new(Proof::LinearNorm(na, nb)),
                                Box::new(Proof::Sym(Box::new(pb))),
                            )),
                        ));
                    }
                    false => {}
                }
            }
        }
        None
    }

    fn prove_cong_d(&self, a: &Term, b: &Term, depth: usize) -> Option<Proof> {
        let (Term::App(f1, args1), Term::App(f2, args2)) = (a, b) else {
            return None;
        };
        if (f1, args1.len()) != (f2, args2.len()) {
            return None;
        }
        let mut arg_proofs = Vec::with_capacity(args1.len());
        for (x, y) in args1.iter().zip(args2.iter()) {
            arg_proofs.push(self.prove_eq_d(x, y, depth)?);
        }
        Some(Proof::Cong {
            fn_id: *f1,
            args: arg_proofs,
        })
    }

    /// Pick a simpler/defining equal term for `atom` via BFS in `self.eqs`,
    /// preferring `Const`, then `Add`/`Sub` defining expressions, then the
    /// canonical minimum term (`nxt < atom`) in the equivalence class.
    fn best_eq_def(
        &self,
        atom: &Term,
        forbidden: &HashSet<Term>,
        prefer_arith: bool,
    ) -> Option<(Term, Proof)> {
        bump_metric(|m| m.eq_bfs_calls = m.eq_bfs_calls.saturating_add(1));
        let mut visited: HashSet<Term> = HashSet::new();
        let mut queue: VecDeque<(Term, Proof)> = VecDeque::new();
        visited.insert(atom.clone());
        queue.push_back((atom.clone(), Proof::Refl(atom.clone())));
        let mut best_const: Option<(Term, Proof)> = None;
        let mut best_arith: Option<(Term, Proof)> = None;
        let mut best_canon: Option<(Term, Proof)> = None;
        while let Some((cur, p_cur)) = queue.pop_front() {
            if let Some(nexts) = self.eqs.get(&cur) {
                for (nxt, p_edge) in nexts {
                    if !visited.insert(nxt.clone()) {
                        continue;
                    }
                    let combined = if cur == *atom {
                        p_edge.clone()
                    } else {
                        Proof::TransEq(Box::new(p_cur.clone()), Box::new(p_edge.clone()))
                    };
                    match nxt {
                        Term::Const(_) => {
                            if !prefer_arith {
                                return Some((nxt.clone(), combined));
                            }
                            match best_const.is_none() {
                                true => {
                                    best_const = Some((nxt.clone(), combined.clone()));
                                }
                                false => {}
                            }
                        }
                        Term::Add(_, _) | Term::Sub(_, _) => match (
                            best_arith.is_none(),
                            !matches!(p_edge, Proof::Sym(inner) if matches!(**inner, Proof::Subst { .. })),
                            !term_contains(nxt, atom),
                            !forbidden.iter().any(|f| term_contains(nxt, f)),
                        ) {
                            (true, true, true, true) => {
                                best_arith = Some((nxt.clone(), combined.clone()));
                            }
                            _ => {}
                        },
                        Term::Var(_) | Term::App(_, _) => match (
                            nxt < atom,
                            !term_contains(nxt, atom),
                            !forbidden.iter().any(|f| term_contains(nxt, f)),
                            best_canon.as_ref().is_none_or(|(b, _)| nxt < b),
                        ) {
                            (true, true, true, true) => {
                                best_canon = Some((nxt.clone(), combined.clone()));
                            }
                            _ => {}
                        },
                        Term::Mul(_, _) | Term::TDiv(_, _) => {}
                    }
                    queue.push_back((nxt.clone(), combined));
                }
            }
        }
        if prefer_arith {
            best_arith.or(best_const).or(best_canon)
        } else {
            best_const.or(best_arith).or(best_canon)
        }
    }

    /// Expand a `Var` or `App` term by substituting known defining equalities
    /// (`Const` or `Add`/`Sub`) using `Proof::Subst`, returning `(expanded, proof of a == expanded)`.
    fn expand_eq(&self, a: &Term) -> (Term, Proof) {
        self.expand_eq_mode(a, false)
    }

    fn expand_eq_mode(&self, a: &Term, prefer_arith_root: bool) -> (Term, Proof) {
        let cache_key = (a.clone(), prefer_arith_root);
        if let Some(cached) = self.expand_eq_cache.borrow().get(&cache_key).cloned() {
            return cached;
        }
        let mut cur = a.clone();
        let mut proof = Proof::Refl(a.clone());
        let mut replaced: HashSet<Term> = HashSet::new();
        // First step: if `a` itself has a direct defining equality, step to it.
        if matches!(a, Term::Var(_) | Term::App(_, _)) {
            if let Some((def, p_def)) = self.best_eq_def(a, &replaced, prefer_arith_root) {
                replaced.insert(a.clone());
                cur = def;
                proof = p_def;
            }
        }
        // Subsequent steps: replace any subterm `sub` of `cur` that does NOT occur
        // in `a` with its defining equality via `Proof::Subst`.
        for _ in 0..16 {
            let mut sub_to_replace: Option<(Term, Term, Proof)> = None;
            let mut stack = vec![cur.clone()];
            while let Some(node) = stack.pop() {
                match &node {
                    Term::Add(x, y) | Term::Sub(x, y) | Term::Mul(x, y) | Term::TDiv(x, y) => {
                        stack.push((**x).clone());
                        stack.push((**y).clone());
                    }
                    Term::Var(_) | Term::App(_, _) => {
                        if !term_contains(a, &node) {
                            match self.best_eq_def(&node, &replaced, false) {
                                Some((def, p_def)) => {
                                    sub_to_replace = Some((node, def, p_def));
                                    break;
                                }
                                None => {}
                            }
                        }
                    }
                    Term::Const(_) => {}
                }
            }
            let (sub, def, p_def) = match sub_to_replace {
                Some(v) => v,
                None => break,
            };
            replaced.insert(sub.clone());
            cur = subst_term_local(&cur, &sub, &def);
            proof = Proof::Subst {
                eq: Box::new(p_def),
                target: Box::new(proof),
            };
        }
        let res = (cur, proof);
        self.expand_eq_cache
            .borrow_mut()
            .insert(cache_key, res.clone());
        res
    }

    /// Expand an arithmetic term `t` into `nt` with proofs of both `t <= nt` and `nt <= t`.
    fn expand_le_pair(&self, t: &Term) -> (Term, Proof, Proof) {
        match t {
            Term::Var(_) | Term::App(_, _) => {
                let (nt, p_eq) = self.expand_eq(t);
                let p_le = Proof::EqToLe(Box::new(p_eq.clone()));
                let p_ge = Proof::EqToLe(Box::new(Proof::Sym(Box::new(p_eq))));
                (nt, p_le, p_ge)
            }
            Term::Add(x, y) => {
                let (nx, px_le, px_ge) = self.expand_le_pair(x);
                let (ny, py_le, py_ge) = self.expand_le_pair(y);
                let nt = Term::add(nx, ny);
                let p_le = Proof::AddLe(Box::new(px_le), Box::new(py_le));
                let p_ge = Proof::AddLe(Box::new(px_ge), Box::new(py_ge));
                (nt, p_le, p_ge)
            }
            Term::Sub(x, y) => {
                let (nx, px_le, px_ge) = self.expand_le_pair(x);
                let (ny, py_le, py_ge) = self.expand_le_pair(y);
                let nt = Term::sub(nx.clone(), ny.clone());
                let p_le = prove_sub_le(x, y, &nx, &ny, 0, px_le, py_ge, t, &nt);
                let p_ge = prove_sub_le(&nx, &ny, x, y, 0, px_ge, py_le, &nt, t);
                (nt, p_le, p_ge)
            }
            Term::Const(_) | Term::Mul(..) | Term::TDiv(..) => {
                let p = Proof::EqToLe(Box::new(Proof::Refl(t.clone())));
                (t.clone(), p.clone(), p)
            }
        }
    }

    fn prove_ne(&self, a: &Term, b: &Term) -> Option<Proof> {
        if let Some(p) = self.nes.get(&(a.clone(), b.clone())) {
            return Some(p.clone());
        }
        if let (Term::Const(x), Term::Const(y)) = (a, b) {
            match x != y {
                true => return Some(Proof::ConstNe(*x, *y)),
                false => {}
            }
        }
        match self.prove_lt(a, b) {
            Some(p) => return Some(Proof::LtToNe(Box::new(p))),
            None => {}
        }
        if let Some(p) = self.prove_lt(b, a) {
            return Some(Proof::NeSym(Box::new(Proof::LtToNe(Box::new(p)))));
        }
        // Equality-modulo-substitution against known disequalities:
        // if `a1 != b1` and `a1 == a` and `b1 == b`, substitute to prove `a != b`.
        for ((a1, b1), p_ne) in &self.nes {
            match (self.prove_eq(a1, a), self.prove_eq(b1, b)) {
                (Some(pa), Some(pb)) => {
                    let mut cur = p_ne.clone();
                    match a1 != a {
                        true => {
                            cur = Proof::Subst {
                                eq: Box::new(pa),
                                target: Box::new(cur),
                            };
                        }
                        false => {}
                    }
                    match b1 != b {
                        true => {
                            cur = Proof::Subst {
                                eq: Box::new(pb),
                                target: Box::new(cur),
                            };
                        }
                        false => {}
                    }
                    return Some(cur);
                }
                _ => {}
            }
        }
        None
    }

    fn prove_le(&self, a: &Term, b: &Term) -> Option<Proof> {
        let mut visited = HashSet::new();
        self.prove_le_d(a, b, MAX_SOLVER_DEPTH, &mut visited)
    }

    fn prove_le_d(
        &self,
        a: &Term,
        b: &Term,
        depth: usize,
        visited: &mut HashSet<(Term, Term)>,
    ) -> Option<Proof> {
        let next = depth.checked_sub(1)?;
        if !visited.insert((a.clone(), b.clone())) {
            return None;
        }
        if let Some(p) = self.known.get(&Fact::Le(a.clone(), b.clone())) {
            return Some(p.clone());
        }
        if let (Term::Const(x), Term::Const(y)) = (a, b) {
            return (*x <= *y).then_some(Proof::ConstLe(*x, *y));
        }
        if let Some(eq_p) = self.prove_eq(a, b) {
            return Some(Proof::EqToLe(Box::new(eq_p)));
        }
        // Interval comparison: `a <= hi_a <= lo_b <= b`.
        if let (Some((ha, pa)), Some((lb, pb))) = (self.eval_hi_d(a, next), self.eval_lo_d(b, next))
        {
            if ha <= lb {
                let mid = Proof::ConstLe(ha, lb);
                return Some(Proof::TransLe(
                    Box::new(Proof::TransLe(Box::new(pa), Box::new(mid))),
                    Box::new(pb),
                ));
            }
        }
        // Direct difference path `a + off <= b` with `off >= 0`.
        if let Some((off, p_diff)) = self.find_diff_path(a, b) {
            if off >= 0 {
                // `a + 0 <= a + off <= b`
                let p0 = Proof::AddLe(
                    Box::new(Proof::EqToLe(Box::new(Proof::Refl(a.clone())))),
                    Box::new(Proof::ConstLe(0, off)),
                );
                let norm = Proof::LinearNorm(a.clone(), Term::add(a.clone(), Term::Const(0)));
                let p_a = Proof::TransLe(Box::new(Proof::EqToLe(Box::new(norm))), Box::new(p0));
                return Some(Proof::TransLe(Box::new(p_a), Box::new(p_diff)));
            }
        }
        // Handle `base_a + ka <= base_b + kb` via difference path `base_a + off <= base_b`
        // where `off >= ka - kb`.
        let (ba, ka) = split_offset(a).unwrap_or((a.clone(), 0));
        let (bb, kb) = split_offset(b).unwrap_or((b.clone(), 0));
        if ka != 0 || kb != 0 {
            if let (Some(need), Some((off, p_diff))) =
                (ka.checked_sub(kb), self.find_diff_path(&ba, &bb))
            {
                if off >= need {
                    // `ba + need <= ba + off <= bb`, then add `kb` to both sides:
                    // `ba + ka <= bb + kb`.
                    let p_ba = Proof::TransLe(
                        Box::new(Proof::AddLe(
                            Box::new(Proof::EqToLe(Box::new(Proof::Refl(ba.clone())))),
                            Box::new(Proof::ConstLe(need, off)),
                        )),
                        Box::new(p_diff),
                    );
                    return Some(add_const_both_sides(
                        &Term::add(ba.clone(), Term::Const(need)),
                        &bb,
                        kb,
                        p_ba,
                        a,
                        b,
                    ));
                }
            }
        }
        // `k <= x - y` follows directly from `y + k <= x` by adding `-y` to both sides.
        if let (Term::Const(k), Term::Sub(x, y)) = (a, b) {
            let lhs_shifted = match *k == 0 {
                true => (**y).clone(),
                false => Term::add((**y).clone(), Term::Const(*k)),
            };
            if let Some(p_yx) = self.prove_le_d(&lhs_shifted, x, next, visited) {
                let neg_y = Term::sub(Term::Const(0), (**y).clone());
                let shifted = Proof::AddLe(
                    Box::new(p_yx),
                    Box::new(Proof::EqToLe(Box::new(Proof::Refl(neg_y.clone())))),
                );
                let n_l = Proof::EqToLe(Box::new(Proof::LinearNorm(
                    Term::Const(*k),
                    Term::add(lhs_shifted, neg_y.clone()),
                )));
                let n_r = Proof::EqToLe(Box::new(Proof::LinearNorm(
                    Term::add((**x).clone(), neg_y),
                    b.clone(),
                )));
                return Some(Proof::TransLe(
                    Box::new(Proof::TransLe(Box::new(n_l), Box::new(shifted))),
                    Box::new(n_r),
                ));
            }
        }
        // Difference inequalities: `(a1 - a2) + ka <= (b1 - b2) + kb`, e.g.
        // `mid - lo + 1 <= hi - lo` and `(hi - (mid + 1)) + 1 <= hi - lo`.
        if let (Term::Sub(a1, a2), Term::Sub(b1, b2)) = (&ba, &bb) {
            let dk = ka.checked_sub(kb)?;
            // Strategy 1: `a1 + dk <= b1` and `b2 <= a2`.
            let u1 = Term::add((**a1).clone(), Term::Const(dk));
            if let (Some(p_pos), Some(p_neg)) = (
                self.prove_le_d(&u1, b1, next, visited),
                self.prove_le_d(b2, a2, next, visited),
            ) {
                return Some(prove_sub_le(&u1, a2, b1, b2, kb, p_pos, p_neg, a, b));
            }
            // Strategy 2: `a1 <= b1` and `b2 + dk <= a2`.
            let v2 = Term::add((**b2).clone(), Term::Const(dk));
            if let (Some(p_pos), Some(p_neg)) = (
                self.prove_le_d(a1, b1, next, visited),
                self.prove_le_d(&v2, a2, next, visited),
            ) {
                return Some(prove_sub_le(a1, a2, b1, &v2, ka, p_pos, p_neg, a, b));
            }
        }
        // Additive monotonicity: `a <= x` and `0 <= y` => `a <= x + y` (and equal to `b`).
        // Skip constant RHS (`x + Const`) which is already handled in O(1) by `find_diff_path` / `split_offset`.
        for (b_eq, p_b_to_beq) in self.collect_eq_class(b) {
            if let Term::Add(x, y) = &b_eq {
                if matches!(y.as_ref(), Term::Const(_)) {
                    continue;
                }
                if let Some(p_0y) = self.prove_le_d(&Term::Const(0), y, next, visited) {
                    if let Some(p_ax) = self.prove_le_d(a, x, next, visited) {
                        let p_sum = Proof::AddLe(Box::new(p_ax), Box::new(p_0y));
                        let p_norm =
                            Proof::LinearNorm(a.clone(), Term::add(a.clone(), Term::Const(0)));
                        let p_le_add = Proof::TransLe(
                            Box::new(Proof::EqToLe(Box::new(p_norm))),
                            Box::new(p_sum),
                        );
                        return Some(Proof::TransLe(
                            Box::new(p_le_add),
                            Box::new(Proof::EqToLe(Box::new(Proof::Sym(Box::new(p_b_to_beq))))),
                        ));
                    }
                }
            }
        }
        // Addition monotonicity: `x + y <= u + v` when `x <= u && y <= v` (or swapped).
        // Short-circuit and skip `Add(x, Const) <= Add(u, Const)` when `y > v` or swapped
        // against constants to avoid 4^N blowup on deeply nested `(((x + 1) + 1) + ...)`.
        if let (Term::Add(x, y), Term::Add(u, v)) = (a, b) {
            match self.prove_le_d(y, v, next, visited) {
                Some(py) => match self.prove_le_d(x, u, next, visited) {
                    Some(px) => return Some(Proof::AddLe(Box::new(px), Box::new(py))),
                    None => {}
                },
                None => {}
            }
            match (y.as_ref(), v.as_ref()) {
                (Term::Const(_), Term::Const(_)) => {}
                _ => match self.prove_le_d(y, u, next, visited) {
                    Some(py) => match self.prove_le_d(x, v, next, visited) {
                        Some(px) => {
                            let sum = Proof::AddLe(Box::new(px), Box::new(py));
                            let swap = Proof::EqToLe(Box::new(Proof::LinearNorm(
                                Term::add((**v).clone(), (**u).clone()),
                                b.clone(),
                            )));
                            return Some(Proof::TransLe(Box::new(sum), Box::new(swap)));
                        }
                        None => {}
                    },
                    None => {}
                },
            }
        }
        // Swapped additive monotonicity: `0 <= x && a <= y => a <= x + y`.
        // (`a <= x && 0 <= y` is already handled by the `collect_eq_class(b)` loop above.)
        if let Term::Add(x, y) = b {
            match self.prove_le_d(a, y, next, visited) {
                Some(pa) => match self.prove_le_d(&Term::Const(0), x, next, visited) {
                    Some(p0) => {
                        let norm = Proof::EqToLe(Box::new(Proof::LinearNorm(
                            a.clone(),
                            Term::add(Term::Const(0), a.clone()),
                        )));
                        let sum = Proof::AddLe(Box::new(p0), Box::new(pa));
                        return Some(Proof::TransLe(Box::new(norm), Box::new(sum)));
                    }
                    None => {}
                },
                None => {}
            }
        }
        match depth > 1 {
            true => {
                // Linear-shift match against any assumed inequality in `env`:
                // if `u <= v` is known and `norm(b - a) == norm(v - u)`, then adding
                // `shift = a - u` to both sides of `u <= v` proves `a <= b` via `AddLe` + `LinearNorm`.
                match self.prove_le_by_linear_shift(a, b) {
                    Some(p) => return Some(p),
                    None => {}
                }
                // Try expanding defining equalities in `a` and `b` and re-proving.
                let (na, pa_le, _) = self.expand_le_pair(a);
                let (nb, _, pb_ge) = self.expand_le_pair(b);
                if na != *a || nb != *b {
                    match self.prove_le_d(&na, &nb, next, visited) {
                        Some(p_mid) => {
                            return Some(Proof::TransLe(
                                Box::new(Proof::TransLe(Box::new(pa_le), Box::new(p_mid))),
                                Box::new(pb_ge),
                            ));
                        }
                        None => {}
                    }
                }
            }
            false => {}
        }
        None
    }

    fn prove_le_by_linear_shift(&self, a: &Term, b: &Term) -> Option<Proof> {
        let (na, pa_le, _) = self.expand_le_pair(a);
        let (nb, _, pb_ge) = self.expand_le_pair(b);
        let goal_form = cert::norm_linear(&Term::sub(nb.clone(), na.clone()))?;
        let env_len = self.env.len();
        let needs_rebuild = match self.linear_shift_cache.borrow().as_ref() {
            Some((cached_len, _)) => *cached_len != env_len,
            None => true,
        };
        if needs_rebuild {
            bump_metric(|m| m.linear_shift_rebuilds = m.linear_shift_rebuilds.saturating_add(1));
            let mut map: HashMap<LinearForm, usize> = HashMap::new();
            for (idx, fact) in self.env.iter().enumerate() {
                let (u, v) = match fact {
                    Fact::Le(Term::Const(_), Term::Var(_))
                    | Fact::Le(Term::Var(_), Term::Const(_)) => continue,
                    Fact::Le(u, v) => (u.clone(), v.clone()),
                    Fact::Lt(u, v) => (Term::add(u.clone(), Term::Const(1)), v.clone()),
                    Fact::Eq(..) | Fact::Ne(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                        continue;
                    }
                };
                let (nu, _, _) = self.expand_le_pair(&u);
                let (nv, _, _) = self.expand_le_pair(&v);
                match cert::norm_linear(&Term::sub(nv, nu)) {
                    Some(form) => {
                        map.entry(form).or_insert(idx);
                    }
                    None => {}
                }
            }
            *self.linear_shift_cache.borrow_mut() = Some((env_len, map));
        }
        let idx = self
            .linear_shift_cache
            .borrow()
            .as_ref()
            .and_then(|(_, map)| map.get(&goal_form).copied())?;
        let (u, v, p_uv) = match self.env.get(idx)? {
            Fact::Le(u, v) => (u.clone(), v.clone(), Proof::Given(idx)),
            Fact::Lt(u, v) => (
                Term::add(u.clone(), Term::Const(1)),
                v.clone(),
                Proof::LtToLeSucc(Box::new(Proof::Given(idx))),
            ),
            Fact::Eq(..) | Fact::Ne(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => return None,
        };
        let (nu, _, pu_ge) = self.expand_le_pair(&u);
        let (nv, pv_le, _) = self.expand_le_pair(&v);
        // `nu <= u <= v <= nv`
        let p_nuv = Proof::TransLe(
            Box::new(Proof::TransLe(Box::new(pu_ge), Box::new(p_uv))),
            Box::new(pv_le),
        );
        let shift = Term::sub(na.clone(), nu.clone());
        let p_shifted = Proof::AddLe(
            Box::new(p_nuv),
            Box::new(Proof::EqToLe(Box::new(Proof::Refl(shift.clone())))),
        );
        let p_l = Proof::EqToLe(Box::new(Proof::LinearNorm(
            na.clone(),
            Term::add(nu, shift.clone()),
        )));
        let p_r = Proof::EqToLe(Box::new(Proof::LinearNorm(
            Term::add(nv, shift),
            nb.clone(),
        )));
        let p_mid = Proof::TransLe(
            Box::new(Proof::TransLe(Box::new(p_l), Box::new(p_shifted))),
            Box::new(p_r),
        );
        Some(Proof::TransLe(
            Box::new(Proof::TransLe(Box::new(pa_le), Box::new(p_mid))),
            Box::new(pb_ge),
        ))
    }

    fn prove_lt(&self, a: &Term, b: &Term) -> Option<Proof> {
        if let Some(p) = self.known.get(&Fact::Lt(a.clone(), b.clone())) {
            return Some(p.clone());
        }
        // `a <= b && a != b => a < b` (only consult direct `nes` to avoid `prove_lt <-> prove_ne` cycle)
        if let Some(p_ne) = self.nes.get(&(a.clone(), b.clone())).cloned() {
            match self.prove_le(a, b) {
                Some(p_le) => return Some(Proof::LeNeToLt(Box::new(p_le), Box::new(p_ne))),
                None => {}
            }
        }
        // `a < b` iff `a + 1 <= b`, so reduce to `prove_le(a + 1, b)` + `LeSuccToLt`!
        let a_plus_1 = Term::add(a.clone(), Term::Const(1));
        if let Some(p) = self.prove_le(&a_plus_1, b) {
            return Some(Proof::LeSuccToLt(Box::new(p)));
        }
        None
    }

    fn prove_bool(&self, t: &Term, want_true: bool) -> Option<Proof> {
        let map = if want_true { &self.trues } else { &self.falses };
        // Check equal terms via `Subst` (substituting an equal 1-arg payload directly
        // when the outer application matches, otherwise substituting the whole term).
        for (known_t, p_known) in map {
            match (known_t, t) {
                (Term::App(f1, a1), Term::App(f2, a2)) => {
                    match (f1 == f2, a1.as_slice(), a2.as_slice()) {
                        (true, [x], [y]) => match self.prove_eq(x, y) {
                            Some(p_eq) => {
                                return Some(Proof::Subst {
                                    eq: Box::new(p_eq),
                                    target: Box::new(p_known.clone()),
                                });
                            }
                            None => {}
                        },
                        _ => {}
                    }
                }
                _ => {}
            }
            if let Some(p_eq) = self.prove_eq(known_t, t) {
                return Some(Proof::Subst {
                    eq: Box::new(p_eq),
                    target: Box::new(p_known.clone()),
                });
            }
        }
        None
    }

    /// Return a human-readable summary of known bounds on a term for diagnostics.
    pub fn describe_term(&self, t: &Term) -> Option<String> {
        let lo = self.eval_lo(t).map(|(v, _)| v);
        let hi = self.eval_hi(t).map(|(v, _)| v);
        match (lo, hi) {
            (Some(l), Some(h)) => match l == h {
                true => Some(format!("== {l}")),
                false => Some(format!("in [{l}, {h}]")),
            },
            (Some(l), None) => Some(format!(">= {l}")),
            (None, Some(h)) => Some(format!("<= {h}")),
            (None, None) => None,
        }
    }
}

/// If `t` is `base + k` or `base - k`, return `Some((base, k))`.
fn split_offset(t: &Term) -> Option<(Term, i128)> {
    match t {
        Term::Add(a, b) => match (a.as_ref(), b.as_ref()) {
            (_, Term::Const(k)) => Some(((**a).clone(), *k)),
            (Term::Const(k), _) => Some(((**b).clone(), *k)),
            _ => None,
        },
        Term::Sub(a, b) => match b.as_ref() {
            Term::Const(k) => k.checked_neg().map(|nk| ((**a).clone(), nk)),
            Term::Var(_)
            | Term::Add(..)
            | Term::Sub(..)
            | Term::Mul(..)
            | Term::TDiv(..)
            | Term::App(..) => None,
        },
        Term::Const(_) | Term::Var(_) | Term::Mul(..) | Term::TDiv(..) | Term::App(..) => None,
    }
}

/// Combine `u1 <= v1` (`p_pos`) and `v2 <= u2` (`p_neg`) into `a <= b`, where
/// `a == (u1 - u2) + shift_k` and `b == (v1 - v2) + shift_k` linearly.
#[allow(clippy::too_many_arguments)]
fn prove_sub_le(
    u1: &Term,
    u2: &Term,
    v1: &Term,
    v2: &Term,
    shift_k: i128,
    p_pos: Proof,
    p_neg: Proof,
    a: &Term,
    b: &Term,
) -> Proof {
    let neg_u2 = Term::sub(Term::Const(0), u2.clone());
    let neg_v2 = Term::sub(Term::Const(0), v2.clone());
    let shift = Term::sub(neg_u2.clone(), v2.clone());
    let p_shift_refl = Proof::EqToLe(Box::new(Proof::Refl(shift.clone())));
    let p_added = Proof::AddLe(Box::new(p_neg), Box::new(p_shift_refl));
    let p_negated = Proof::TransLe(
        Box::new(Proof::TransLe(
            Box::new(Proof::EqToLe(Box::new(Proof::LinearNorm(
                neg_u2.clone(),
                Term::add(v2.clone(), shift.clone()),
            )))),
            Box::new(p_added),
        )),
        Box::new(Proof::EqToLe(Box::new(Proof::LinearNorm(
            Term::add(u2.clone(), shift),
            neg_v2.clone(),
        )))),
    );
    let lhs_raw = Term::add(u1.clone(), neg_u2);
    let rhs_raw = Term::add(v1.clone(), neg_v2);
    let p_diff = Proof::AddLe(Box::new(p_pos), Box::new(p_negated));
    add_const_both_sides(&lhs_raw, &rhs_raw, shift_k, p_diff, a, b)
}

/// Given `proof` of `lhs <= rhs`, adds `Const(k)` to both sides and normalizes
/// to `want_lhs <= want_rhs` using `LinearNorm`.
fn add_const_both_sides(
    lhs: &Term,
    rhs: &Term,
    k: i128,
    proof: Proof,
    want_lhs: &Term,
    want_rhs: &Term,
) -> Proof {
    let added_l = Term::add(lhs.clone(), Term::Const(k));
    let added_r = Term::add(rhs.clone(), Term::Const(k));
    let shifted = Proof::AddLe(Box::new(proof), Box::new(Proof::ConstLe(k, k)));
    let left_eq = Proof::EqToLe(Box::new(Proof::LinearNorm(want_lhs.clone(), added_l)));
    let right_eq = Proof::EqToLe(Box::new(Proof::LinearNorm(added_r, want_rhs.clone())));
    Proof::TransLe(
        Box::new(Proof::TransLe(Box::new(left_eq), Box::new(shifted))),
        Box::new(right_eq),
    )
}

/// Combine `src + off1 <= mid` and `mid + off2 <= dst` into `src + (off1 + off2) <= dst`.
fn chain_diff(
    src: &Term,
    mid: &Term,
    off1: i128,
    off2: i128,
    total_off: i128,
    p1: Proof,
    p2: Proof,
) -> Proof {
    let p1_lhs = Term::add(src.clone(), Term::Const(off1));
    let p2_norm = if off2 == 0 {
        let n = Proof::EqToLe(Box::new(Proof::LinearNorm(
            Term::add(mid.clone(), Term::Const(0)),
            mid.clone(),
        )));
        Proof::TransLe(Box::new(n), Box::new(p2))
    } else {
        p2
    };
    let want_lhs = Term::add(src.clone(), Term::Const(total_off));
    let want_mid = Term::add(mid.clone(), Term::Const(off2));
    let p1_shifted = add_const_both_sides(&p1_lhs, mid, off2, p1, &want_lhs, &want_mid);
    Proof::TransLe(Box::new(p1_shifted), Box::new(p2_norm))
}

/// From `b + offset <= a`, derive `Const(offset) <= a - b` by adding `-b`.
fn shift_diff_to_const_lo(b: &Term, a: &Term, offset: i128, p_edge: Proof) -> Proof {
    let neg_b = Term::sub(Term::Const(0), b.clone());
    let lhs = Term::add(b.clone(), Term::Const(offset));
    let added_l = Term::add(lhs, neg_b.clone());
    let added_r = Term::add(a.clone(), neg_b.clone());
    let want_l = Term::Const(offset);
    let want_r = Term::sub(a.clone(), b.clone());
    let shifted = Proof::AddLe(
        Box::new(p_edge),
        Box::new(Proof::EqToLe(Box::new(Proof::Refl(neg_b)))),
    );
    let n_l = Proof::EqToLe(Box::new(Proof::LinearNorm(want_l, added_l)));
    let n_r = Proof::EqToLe(Box::new(Proof::LinearNorm(added_r, want_r)));
    Proof::TransLe(
        Box::new(Proof::TransLe(Box::new(n_l), Box::new(shifted))),
        Box::new(n_r),
    )
}

/// From `la <= a` (`pa`) and `b <= hb` (`pb`), prove `la - hb <= a - b`.
fn prove_sub_lo(a: &Term, b: &Term, la: i128, hb: i128, pa: Proof, pb: Proof, diff: i128) -> Proof {
    let shift = Term::sub(Term::sub(Term::Const(0), b.clone()), Term::Const(hb));
    let neg_hb = Term::sub(Term::Const(0), Term::Const(hb));
    let neg_b = Term::sub(Term::Const(0), b.clone());
    let pb_neg = Proof::TransLe(
        Box::new(Proof::TransLe(
            Box::new(Proof::EqToLe(Box::new(Proof::LinearNorm(
                neg_hb.clone(),
                Term::add(b.clone(), shift.clone()),
            )))),
            Box::new(Proof::AddLe(
                Box::new(pb),
                Box::new(Proof::EqToLe(Box::new(Proof::Refl(shift.clone())))),
            )),
        )),
        Box::new(Proof::EqToLe(Box::new(Proof::LinearNorm(
            Term::add(Term::Const(hb), shift),
            neg_b.clone(),
        )))),
    );
    let sum = Proof::AddLe(Box::new(pa), Box::new(pb_neg));
    let n_l = Proof::EqToLe(Box::new(Proof::LinearNorm(
        Term::Const(diff),
        Term::add(Term::Const(la), neg_hb),
    )));
    let n_r = Proof::EqToLe(Box::new(Proof::LinearNorm(
        Term::add(a.clone(), neg_b),
        Term::sub(a.clone(), b.clone()),
    )));
    Proof::TransLe(
        Box::new(Proof::TransLe(Box::new(n_l), Box::new(sum))),
        Box::new(n_r),
    )
}

/// From `a <= ha` (`pa`) and `lb <= b` (`pb`), prove `a - b <= ha - lb`.
fn prove_sub_hi(a: &Term, b: &Term, ha: i128, lb: i128, pa: Proof, pb: Proof, diff: i128) -> Proof {
    let shift = Term::sub(Term::sub(Term::Const(0), b.clone()), Term::Const(lb));
    let neg_b = Term::sub(Term::Const(0), b.clone());
    let neg_lb = Term::sub(Term::Const(0), Term::Const(lb));
    let pb_neg = Proof::TransLe(
        Box::new(Proof::TransLe(
            Box::new(Proof::EqToLe(Box::new(Proof::LinearNorm(
                neg_b.clone(),
                Term::add(Term::Const(lb), shift.clone()),
            )))),
            Box::new(Proof::AddLe(
                Box::new(pb),
                Box::new(Proof::EqToLe(Box::new(Proof::Refl(shift.clone())))),
            )),
        )),
        Box::new(Proof::EqToLe(Box::new(Proof::LinearNorm(
            Term::add(b.clone(), shift),
            neg_lb.clone(),
        )))),
    );
    let sum = Proof::AddLe(Box::new(pa), Box::new(pb_neg));
    let n_l = Proof::EqToLe(Box::new(Proof::LinearNorm(
        Term::sub(a.clone(), b.clone()),
        Term::add(a.clone(), neg_b),
    )));
    let n_r = Proof::EqToLe(Box::new(Proof::LinearNorm(
        Term::add(Term::Const(ha), neg_lb),
        Term::Const(diff),
    )));
    Proof::TransLe(
        Box::new(Proof::TransLe(Box::new(n_l), Box::new(sum))),
        Box::new(n_r),
    )
}

fn term_contains(haystack: &Term, needle: &Term) -> bool {
    if haystack == needle {
        return true;
    }
    match haystack {
        Term::Add(a, b) | Term::Sub(a, b) | Term::Mul(a, b) | Term::TDiv(a, b) => {
            term_contains(a, needle) || term_contains(b, needle)
        }
        Term::App(_, args) => args.iter().any(|a| term_contains(a, needle)),
        Term::Const(_) | Term::Var(_) => false,
    }
}

fn subst_term_local(t: &Term, lhs: &Term, rhs: &Term) -> Term {
    match t == lhs {
        true => return rhs.clone(),
        false => {}
    }
    match t {
        Term::Const(n) => Term::Const(*n),
        Term::Var(id) => Term::Var(*id),
        Term::Add(a, b) => Term::add(subst_term_local(a, lhs, rhs), subst_term_local(b, lhs, rhs)),
        Term::Sub(a, b) => Term::sub(subst_term_local(a, lhs, rhs), subst_term_local(b, lhs, rhs)),
        Term::Mul(a, b) => Term::mul(subst_term_local(a, lhs, rhs), subst_term_local(b, lhs, rhs)),
        Term::TDiv(a, b) => {
            Term::tdiv(subst_term_local(a, lhs, rhs), subst_term_local(b, lhs, rhs))
        }
        Term::App(id, args) => Term::App(
            *id,
            args.iter().map(|a| subst_term_local(a, lhs, rhs)).collect(),
        ),
    }
}
