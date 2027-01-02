//! Tiny trusted certificate checker (`cert_check`).
//!
//! Mirrors `formal/Buri/Verify/Cert.lean` 1-to-1. Every rule here is
//! machine-checked sound in Lean 4 (`Buri.Verify.check_sound`, zero `sorryAx`)
//! and cross-checked by `cli/tests/vectors/lean.rs` against
//! `formal/vectors/cert.txt`.
//!
//! Zero search, zero heuristics, zero panics: any malformed or unsound step
//! returns `None` and fails closed.

/// A mathematical integer/predicate term. Variant order matches `Term.cmp` in
/// `formal/Buri/Verify/Cert.lean` so derived `Ord` agrees with Lean's ordering.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Term {
    Const(i128),
    Var(u32),
    Add(Box<Term>, Box<Term>),
    Sub(Box<Term>, Box<Term>),
    Mul(Box<Term>, Box<Term>),
    TDiv(Box<Term>, Box<Term>),
    App(u32, Vec<Term>),
}

const MAX_DEPTH: usize = 256;

impl Term {
    #[allow(
        clippy::should_implement_trait,
        reason = "AST constructor mirroring Lean Term.add"
    )]
    pub fn add(a: Term, b: Term) -> Term {
        Term::Add(Box::new(a), Box::new(b))
    }

    #[allow(
        clippy::should_implement_trait,
        reason = "AST constructor mirroring Lean Term.sub"
    )]
    pub fn sub(a: Term, b: Term) -> Term {
        Term::Sub(Box::new(a), Box::new(b))
    }

    #[allow(
        clippy::should_implement_trait,
        reason = "AST constructor mirroring Lean Term.mul"
    )]
    pub fn mul(a: Term, b: Term) -> Term {
        Term::Mul(Box::new(a), Box::new(b))
    }

    pub fn tdiv(a: Term, b: Term) -> Term {
        Term::TDiv(Box::new(a), Box::new(b))
    }

    /// Top-down structural substitution: replace every occurrence of `lhs`
    /// with `rhs`. Matches `Term.substTerm` in Lean; fails closed (`None`)
    /// if recursion depth exceeds `MAX_DEPTH`.
    fn subst_d(&self, lhs: &Term, rhs: &Term, depth: usize) -> Option<Term> {
        let next = depth.checked_sub(1)?;
        if self == lhs {
            return Some(rhs.clone());
        }
        Some(match self {
            Term::Const(n) => Term::Const(*n),
            Term::Var(id) => Term::Var(*id),
            Term::Add(a, b) => Term::add(a.subst_d(lhs, rhs, next)?, b.subst_d(lhs, rhs, next)?),
            Term::Sub(a, b) => Term::sub(a.subst_d(lhs, rhs, next)?, b.subst_d(lhs, rhs, next)?),
            Term::Mul(a, b) => Term::mul(a.subst_d(lhs, rhs, next)?, b.subst_d(lhs, rhs, next)?),
            Term::TDiv(a, b) => Term::tdiv(a.subst_d(lhs, rhs, next)?, b.subst_d(lhs, rhs, next)?),
            Term::App(id, args) => {
                let mut out = Vec::with_capacity(args.len());
                for a in args {
                    out.push(a.subst_d(lhs, rhs, next)?);
                }
                Term::App(*id, out)
            }
        })
    }
}

/// An atomic proposition checked by `check`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Fact {
    Eq(Term, Term),
    Ne(Term, Term),
    Le(Term, Term),
    Lt(Term, Term),
    BoolTrue(Term),
    BoolFalse(Term),
}

impl Fact {
    fn subst_d(&self, lhs: &Term, rhs: &Term, depth: usize) -> Option<Fact> {
        Some(match self {
            Fact::Eq(a, b) => Fact::Eq(a.subst_d(lhs, rhs, depth)?, b.subst_d(lhs, rhs, depth)?),
            Fact::Ne(a, b) => Fact::Ne(a.subst_d(lhs, rhs, depth)?, b.subst_d(lhs, rhs, depth)?),
            Fact::Le(a, b) => Fact::Le(a.subst_d(lhs, rhs, depth)?, b.subst_d(lhs, rhs, depth)?),
            Fact::Lt(a, b) => Fact::Lt(a.subst_d(lhs, rhs, depth)?, b.subst_d(lhs, rhs, depth)?),
            Fact::BoolTrue(t) => Fact::BoolTrue(t.subst_d(lhs, rhs, depth)?),
            Fact::BoolFalse(t) => Fact::BoolFalse(t.subst_d(lhs, rhs, depth)?),
        })
    }
}

/// One step of a proof tree. Matches `Buri.Verify.Proof` in Lean.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Proof {
    Given(usize),
    Refl(Term),
    Sym(Box<Proof>),
    TransEq(Box<Proof>, Box<Proof>),
    Cong {
        fn_id: u32,
        args: Vec<Proof>,
    },
    Subst {
        eq: Box<Proof>,
        target: Box<Proof>,
    },
    ConstLe(i128, i128),
    ConstNe(i128, i128),
    EqToLe(Box<Proof>),
    LtToLeSucc(Box<Proof>),
    LeSuccToLt(Box<Proof>),
    LtToLe(Box<Proof>),
    LtToNe(Box<Proof>),
    LeNeToLt(Box<Proof>, Box<Proof>),
    NeSym(Box<Proof>),
    TransLe(Box<Proof>, Box<Proof>),
    TransLtLe(Box<Proof>, Box<Proof>),
    TransLeLt(Box<Proof>, Box<Proof>),
    AddLe(Box<Proof>, Box<Proof>),
    MulConstLe {
        k: i128,
        inner: Box<Proof>,
    },
    MulNonNegBounds {
        a_lo: Box<Proof>,
        a_hi: Box<Proof>,
        b_lo: Box<Proof>,
        b_hi: Box<Proof>,
    },
    MulNonNeg {
        a_lo: Box<Proof>,
        b_lo: Box<Proof>,
    },
    LinearNorm(Term, Term),
    TDivShrink {
        a_pos: Box<Proof>,
        b_ge2: Box<Proof>,
    },
    TDivNonNeg {
        a_nn: Box<Proof>,
        b_pos: Box<Proof>,
    },
    ContradictionLt {
        p: Box<Proof>,
        goal: Fact,
    },
    ContradictionEqNe {
        p_eq: Box<Proof>,
        p_ne: Box<Proof>,
        goal: Fact,
    },
    ContradictionBool {
        p_t: Box<Proof>,
        p_f: Box<Proof>,
        goal: Fact,
    },
}

/// Canonical affine form `constant + sum(coeff * atom)` with `atoms` sorted by
/// `Term`'s `Ord` and all zero coefficients dropped.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct LinearForm {
    constant: i128,
    terms: Vec<(Term, i128)>,
}

fn insert_linear(terms: &mut Vec<(Term, i128)>, atom: Term, coeff: i128) -> Option<()> {
    match terms.binary_search_by(|(t, _)| t.cmp(&atom)) {
        Ok(idx) => {
            let (_, existing) = terms.get_mut(idx)?;
            let sum = existing.checked_add(coeff)?;
            if sum == 0 {
                terms.remove(idx);
            } else {
                *existing = sum;
            }
        }
        Err(idx) => {
            terms.insert(idx, (atom, coeff));
        }
    }
    Some(())
}

fn add_linear(mut a: LinearForm, b: LinearForm) -> Option<LinearForm> {
    a.constant = a.constant.checked_add(b.constant)?;
    for (atom, coeff) in b.terms {
        insert_linear(&mut a.terms, atom, coeff)?;
    }
    Some(a)
}

fn scale_linear(k: i128, a: LinearForm) -> Option<LinearForm> {
    match k == 0 {
        true => {
            return Some(LinearForm {
                constant: 0,
                terms: Vec::new(),
            });
        }
        false => {}
    }
    let constant = a.constant.checked_mul(k)?;
    let mut terms = Vec::with_capacity(a.terms.len());
    for (atom, coeff) in a.terms {
        let scaled = coeff.checked_mul(k)?;
        terms.push((atom, scaled));
    }
    Some(LinearForm { constant, terms })
}

pub fn norm_linear(t: &Term) -> Option<LinearForm> {
    norm_linear_d(t, MAX_DEPTH)
}

fn norm_linear_d(t: &Term, depth: usize) -> Option<LinearForm> {
    let next = depth.checked_sub(1)?;
    match t {
        Term::Const(n) => Some(LinearForm {
            constant: *n,
            terms: Vec::new(),
        }),
        Term::Add(a, b) => add_linear(norm_linear_d(a, next)?, norm_linear_d(b, next)?),
        Term::Sub(a, b) => {
            let na = norm_linear_d(a, next)?;
            let nb = scale_linear(-1, norm_linear_d(b, next)?)?;
            add_linear(na, nb)
        }
        Term::Mul(a, b) => {
            let na = norm_linear_d(a, next)?;
            let nb = norm_linear_d(b, next)?;
            match (na.terms.is_empty(), nb.terms.is_empty()) {
                (true, _) => scale_linear(na.constant, nb),
                (false, true) => scale_linear(nb.constant, na),
                (false, false) => Some(LinearForm {
                    constant: 0,
                    terms: vec![(t.clone(), 1)],
                }),
            }
        }
        Term::Var(_) | Term::TDiv(_, _) | Term::App(_, _) => Some(LinearForm {
            constant: 0,
            terms: vec![(t.clone(), 1)],
        }),
    }
}

/// Returns `true` iff `a` and `b` normalize to identical affine forms.
/// Fail-closed on `i128` overflow (`false`).
pub fn linear_eq(a: &Term, b: &Term) -> bool {
    match (norm_linear(a), norm_linear(b)) {
        (Some(na), Some(nb)) => na == nb,
        _ => false,
    }
}

/// Checks `proof` against `env`, returning the proved `Fact` or `None` if any
/// step is invalid or recursion exceeds `MAX_DEPTH`. Matches `Buri.Verify.check`
/// in `formal/Buri/Verify/Cert.lean`.
pub fn check(env: &[Fact], proof: &Proof) -> Option<Fact> {
    check_d(env, proof, MAX_DEPTH)
}

fn check_d(env: &[Fact], proof: &Proof, depth: usize) -> Option<Fact> {
    let next = depth.checked_sub(1)?;
    match proof {
        Proof::Given(idx) => env.get(*idx).cloned(),
        Proof::Refl(t) => Some(Fact::Eq(t.clone(), t.clone())),
        Proof::Sym(p) => match check_d(env, p, next)? {
            Fact::Eq(a, b) => Some(Fact::Eq(b, a)),
            Fact::Ne(..) | Fact::Le(..) | Fact::Lt(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::TransEq(p1, p2) => match (check_d(env, p1, next)?, check_d(env, p2, next)?) {
            (Fact::Eq(a, b1), Fact::Eq(b2, c)) => (b1 == b2).then_some(Fact::Eq(a, c)),
            _ => None,
        },
        Proof::Cong { fn_id, args } => {
            let mut lhs = Vec::with_capacity(args.len());
            let mut rhs = Vec::with_capacity(args.len());
            for p in args {
                match check_d(env, p, next)? {
                    Fact::Eq(a, b) => {
                        lhs.push(a);
                        rhs.push(b);
                    }
                    Fact::Ne(..)
                    | Fact::Le(..)
                    | Fact::Lt(..)
                    | Fact::BoolTrue(_)
                    | Fact::BoolFalse(_) => return None,
                }
            }
            Some(Fact::Eq(Term::App(*fn_id, lhs), Term::App(*fn_id, rhs)))
        }
        Proof::Subst { eq, target } => match check_d(env, eq, next)? {
            Fact::Eq(lhs, rhs) => check_d(env, target, next)?.subst_d(&lhs, &rhs, next),
            Fact::Ne(..) | Fact::Le(..) | Fact::Lt(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::ConstLe(a, b) => (*a <= *b).then_some(Fact::Le(Term::Const(*a), Term::Const(*b))),
        Proof::ConstNe(a, b) => (*a != *b).then_some(Fact::Ne(Term::Const(*a), Term::Const(*b))),
        Proof::EqToLe(p) => match check_d(env, p, next)? {
            Fact::Eq(a, b) => Some(Fact::Le(a, b)),
            Fact::Ne(..) | Fact::Le(..) | Fact::Lt(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::LtToLeSucc(p) => match check_d(env, p, next)? {
            Fact::Lt(a, b) => Some(Fact::Le(Term::add(a, Term::Const(1)), b)),
            Fact::Eq(..) | Fact::Ne(..) | Fact::Le(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::LeSuccToLt(p) => match check_d(env, p, next)? {
            Fact::Le(Term::Add(a, one), b) => (*one == Term::Const(1)).then_some(Fact::Lt(*a, b)),
            Fact::Eq(..)
            | Fact::Ne(..)
            | Fact::Le(..)
            | Fact::Lt(..)
            | Fact::BoolTrue(_)
            | Fact::BoolFalse(_) => None,
        },
        Proof::LtToLe(p) => match check_d(env, p, next)? {
            Fact::Lt(a, b) => Some(Fact::Le(a, b)),
            Fact::Eq(..) | Fact::Ne(..) | Fact::Le(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::LtToNe(p) => match check_d(env, p, next)? {
            Fact::Lt(a, b) => Some(Fact::Ne(a, b)),
            Fact::Eq(..) | Fact::Ne(..) | Fact::Le(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::LeNeToLt(p_le, p_ne) => {
            match (check_d(env, p_le, next)?, check_d(env, p_ne, next)?) {
                (Fact::Le(a1, b1), Fact::Ne(a2, b2)) => {
                    ((&a1, &b1) == (&a2, &b2)).then_some(Fact::Lt(a1, b1))
                }
                _ => None,
            }
        }
        Proof::NeSym(p) => match check_d(env, p, next)? {
            Fact::Ne(a, b) => Some(Fact::Ne(b, a)),
            Fact::Eq(..) | Fact::Le(..) | Fact::Lt(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::TransLe(p1, p2) => match (check_d(env, p1, next)?, check_d(env, p2, next)?) {
            (Fact::Le(a, b1), Fact::Le(b2, c)) => (b1 == b2).then_some(Fact::Le(a, c)),
            _ => None,
        },
        Proof::TransLtLe(p1, p2) => match (check_d(env, p1, next)?, check_d(env, p2, next)?) {
            (Fact::Lt(a, b1), Fact::Le(b2, c)) => (b1 == b2).then_some(Fact::Lt(a, c)),
            _ => None,
        },
        Proof::TransLeLt(p1, p2) => match (check_d(env, p1, next)?, check_d(env, p2, next)?) {
            (Fact::Le(a, b1), Fact::Lt(b2, c)) => (b1 == b2).then_some(Fact::Lt(a, c)),
            _ => None,
        },
        Proof::AddLe(p1, p2) => match (check_d(env, p1, next)?, check_d(env, p2, next)?) {
            (Fact::Le(a, b), Fact::Le(c, d)) => Some(Fact::Le(Term::add(a, c), Term::add(b, d))),
            _ => None,
        },
        Proof::MulConstLe { k, inner } => (*k >= 0)
            .then(|| match check_d(env, inner, next)? {
                Fact::Le(a, b) => Some(Fact::Le(
                    Term::mul(Term::Const(*k), a),
                    Term::mul(Term::Const(*k), b),
                )),
                Fact::Eq(..)
                | Fact::Ne(..)
                | Fact::Lt(..)
                | Fact::BoolTrue(_)
                | Fact::BoolFalse(_) => None,
            })
            .flatten(),
        Proof::MulNonNegBounds {
            a_lo,
            a_hi,
            b_lo,
            b_hi,
        } => match (
            check_d(env, a_lo, next)?,
            check_d(env, a_hi, next)?,
            check_d(env, b_lo, next)?,
            check_d(env, b_hi, next)?,
        ) {
            (
                Fact::Le(Term::Const(0), a1),
                Fact::Le(a2, a_max),
                Fact::Le(Term::Const(0), b1),
                Fact::Le(b2, b_max),
            ) => ((&a1, &b1) == (&a2, &b2))
                .then_some(Fact::Le(Term::mul(a1, b1), Term::mul(a_max, b_max))),
            _ => None,
        },
        Proof::MulNonNeg { a_lo, b_lo } => {
            match (check_d(env, a_lo, next)?, check_d(env, b_lo, next)?) {
                (Fact::Le(Term::Const(0), a), Fact::Le(Term::Const(0), b)) => {
                    Some(Fact::Le(Term::Const(0), Term::mul(a, b)))
                }
                _ => None,
            }
        }
        Proof::LinearNorm(a, b) => linear_eq(a, b).then(|| Fact::Eq(a.clone(), b.clone())),
        Proof::TDivShrink { a_pos, b_ge2 } => {
            match (check_d(env, a_pos, next)?, check_d(env, b_ge2, next)?) {
                (Fact::Le(Term::Const(1), a), Fact::Le(Term::Const(2), b)) => {
                    Some(Fact::Lt(Term::tdiv(a.clone(), b), a))
                }
                _ => None,
            }
        }
        Proof::TDivNonNeg { a_nn, b_pos } => {
            match (check_d(env, a_nn, next)?, check_d(env, b_pos, next)?) {
                (Fact::Le(Term::Const(0), a), Fact::Le(Term::Const(1), b)) => {
                    Some(Fact::Le(Term::Const(0), Term::tdiv(a, b)))
                }
                _ => None,
            }
        }
        Proof::ContradictionLt { p, goal } => match check_d(env, p, next)? {
            Fact::Lt(a, b) => (a == b).then(|| goal.clone()),
            Fact::Eq(..) | Fact::Ne(..) | Fact::Le(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => {
                None
            }
        },
        Proof::ContradictionEqNe { p_eq, p_ne, goal } => {
            match (check_d(env, p_eq, next)?, check_d(env, p_ne, next)?) {
                (Fact::Eq(a1, b1), Fact::Ne(a2, b2)) => {
                    ((&a1, &b1) == (&a2, &b2)).then(|| goal.clone())
                }
                _ => None,
            }
        }
        Proof::ContradictionBool { p_t, p_f, goal } => {
            match (check_d(env, p_t, next)?, check_d(env, p_f, next)?) {
                (Fact::BoolTrue(t1), Fact::BoolFalse(t2)) => (t1 == t2).then(|| goal.clone()),
                _ => None,
            }
        }
    }
}

/// Checks `proof` against `env` and verifies that it establishes `expected`.
pub fn check_goal(env: &[Fact], proof: &Proof, expected: &Fact) -> bool {
    check(env, proof).as_ref() == Some(expected)
}
