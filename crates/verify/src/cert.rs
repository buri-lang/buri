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
    /// with `rhs`. Matches `Term.substTerm` in Lean.
    pub fn subst(&self, lhs: &Term, rhs: &Term) -> Term {
        if self == lhs {
            return rhs.clone();
        }
        match self {
            Term::Const(n) => Term::Const(*n),
            Term::Var(id) => Term::Var(*id),
            Term::Add(a, b) => Term::add(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Term::Sub(a, b) => Term::sub(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Term::Mul(a, b) => Term::mul(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Term::TDiv(a, b) => Term::tdiv(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Term::App(id, args) => Term::App(*id, args.iter().map(|a| a.subst(lhs, rhs)).collect()),
        }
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
    pub fn subst(&self, lhs: &Term, rhs: &Term) -> Fact {
        match self {
            Fact::Eq(a, b) => Fact::Eq(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Fact::Ne(a, b) => Fact::Ne(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Fact::Le(a, b) => Fact::Le(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Fact::Lt(a, b) => Fact::Lt(a.subst(lhs, rhs), b.subst(lhs, rhs)),
            Fact::BoolTrue(t) => Fact::BoolTrue(t.subst(lhs, rhs)),
            Fact::BoolFalse(t) => Fact::BoolFalse(t.subst(lhs, rhs)),
        }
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
#[derive(Clone, PartialEq, Eq, Debug)]
struct LinearForm {
    constant: i128,
    terms: Vec<(Term, i128)>,
}

fn insert_linear(terms: &mut Vec<(Term, i128)>, atom: Term, coeff: i128) -> Option<()> {
    if coeff == 0 {
        return Some(());
    }
    match terms.binary_search_by(|(t, _)| t.cmp(&atom)) {
        Ok(idx) => {
            if let Some((_, existing)) = terms.get_mut(idx) {
                let sum = existing.checked_add(coeff)?;
                if sum == 0 {
                    terms.remove(idx);
                } else {
                    *existing = sum;
                }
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
    if k == 0 {
        return Some(LinearForm {
            constant: 0,
            terms: Vec::new(),
        });
    }
    let constant = a.constant.checked_mul(k)?;
    let mut terms = Vec::with_capacity(a.terms.len());
    for (atom, coeff) in a.terms {
        let scaled = coeff.checked_mul(k)?;
        if scaled != 0 {
            terms.push((atom, scaled));
        }
    }
    Some(LinearForm { constant, terms })
}

fn norm_linear(t: &Term) -> Option<LinearForm> {
    match t {
        Term::Const(n) => Some(LinearForm {
            constant: *n,
            terms: Vec::new(),
        }),
        Term::Add(a, b) => add_linear(norm_linear(a)?, norm_linear(b)?),
        Term::Sub(a, b) => {
            let na = norm_linear(a)?;
            let nb = scale_linear(-1, norm_linear(b)?)?;
            add_linear(na, nb)
        }
        Term::Mul(a, b) => {
            let na = norm_linear(a)?;
            let nb = norm_linear(b)?;
            if na.terms.is_empty() {
                scale_linear(na.constant, nb)
            } else if nb.terms.is_empty() {
                scale_linear(nb.constant, na)
            } else {
                Some(LinearForm {
                    constant: 0,
                    terms: vec![(t.clone(), 1)],
                })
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
/// step is invalid. Matches `Buri.Verify.check` in `formal/Buri/Verify/Cert.lean`.
pub fn check(env: &[Fact], proof: &Proof) -> Option<Fact> {
    match proof {
        Proof::Given(idx) => env.get(*idx).cloned(),
        Proof::Refl(t) => Some(Fact::Eq(t.clone(), t.clone())),
        Proof::Sym(p) => match check(env, p)? {
            Fact::Eq(a, b) => Some(Fact::Eq(b, a)),
            _ => None,
        },
        Proof::TransEq(p1, p2) => match (check(env, p1)?, check(env, p2)?) {
            (Fact::Eq(a, b1), Fact::Eq(b2, c)) if b1 == b2 => Some(Fact::Eq(a, c)),
            _ => None,
        },
        Proof::Cong { fn_id, args } => {
            let mut lhs = Vec::with_capacity(args.len());
            let mut rhs = Vec::with_capacity(args.len());
            for p in args {
                match check(env, p)? {
                    Fact::Eq(a, b) => {
                        lhs.push(a);
                        rhs.push(b);
                    }
                    _ => return None,
                }
            }
            Some(Fact::Eq(Term::App(*fn_id, lhs), Term::App(*fn_id, rhs)))
        }
        Proof::Subst { eq, target } => match check(env, eq)? {
            Fact::Eq(lhs, rhs) => Some(check(env, target)?.subst(&lhs, &rhs)),
            _ => None,
        },
        Proof::ConstLe(a, b) => (*a <= *b).then_some(Fact::Le(Term::Const(*a), Term::Const(*b))),
        Proof::ConstNe(a, b) => (*a != *b).then_some(Fact::Ne(Term::Const(*a), Term::Const(*b))),
        Proof::EqToLe(p) => match check(env, p)? {
            Fact::Eq(a, b) => Some(Fact::Le(a, b)),
            _ => None,
        },
        Proof::LtToLeSucc(p) => match check(env, p)? {
            Fact::Lt(a, b) => Some(Fact::Le(Term::add(a, Term::Const(1)), b)),
            _ => None,
        },
        Proof::LeSuccToLt(p) => match check(env, p)? {
            Fact::Le(Term::Add(a, one), b) if *one == Term::Const(1) => Some(Fact::Lt(*a, b)),
            _ => None,
        },
        Proof::LtToLe(p) => match check(env, p)? {
            Fact::Lt(a, b) => Some(Fact::Le(a, b)),
            _ => None,
        },
        Proof::LtToNe(p) => match check(env, p)? {
            Fact::Lt(a, b) => Some(Fact::Ne(a, b)),
            _ => None,
        },
        Proof::LeNeToLt(p_le, p_ne) => match (check(env, p_le)?, check(env, p_ne)?) {
            (Fact::Le(a1, b1), Fact::Ne(a2, b2)) if a1 == a2 && b1 == b2 => Some(Fact::Lt(a1, b1)),
            _ => None,
        },
        Proof::NeSym(p) => match check(env, p)? {
            Fact::Ne(a, b) => Some(Fact::Ne(b, a)),
            _ => None,
        },
        Proof::TransLe(p1, p2) => match (check(env, p1)?, check(env, p2)?) {
            (Fact::Le(a, b1), Fact::Le(b2, c)) if b1 == b2 => Some(Fact::Le(a, c)),
            _ => None,
        },
        Proof::TransLtLe(p1, p2) => match (check(env, p1)?, check(env, p2)?) {
            (Fact::Lt(a, b1), Fact::Le(b2, c)) if b1 == b2 => Some(Fact::Lt(a, c)),
            _ => None,
        },
        Proof::TransLeLt(p1, p2) => match (check(env, p1)?, check(env, p2)?) {
            (Fact::Le(a, b1), Fact::Lt(b2, c)) if b1 == b2 => Some(Fact::Lt(a, c)),
            _ => None,
        },
        Proof::AddLe(p1, p2) => match (check(env, p1)?, check(env, p2)?) {
            (Fact::Le(a, b), Fact::Le(c, d)) => Some(Fact::Le(Term::add(a, c), Term::add(b, d))),
            _ => None,
        },
        Proof::MulConstLe { k, inner } => {
            if *k < 0 {
                return None;
            }
            match check(env, inner)? {
                Fact::Le(a, b) => Some(Fact::Le(
                    Term::mul(Term::Const(*k), a),
                    Term::mul(Term::Const(*k), b),
                )),
                _ => None,
            }
        }
        Proof::MulNonNegBounds {
            a_lo,
            a_hi,
            b_lo,
            b_hi,
        } => match (
            check(env, a_lo)?,
            check(env, a_hi)?,
            check(env, b_lo)?,
            check(env, b_hi)?,
        ) {
            (
                Fact::Le(Term::Const(0), a1),
                Fact::Le(a2, a_max),
                Fact::Le(Term::Const(0), b1),
                Fact::Le(b2, b_max),
            ) if a1 == a2 && b1 == b2 => Some(Fact::Le(Term::mul(a1, b1), Term::mul(a_max, b_max))),
            _ => None,
        },
        Proof::MulNonNeg { a_lo, b_lo } => match (check(env, a_lo)?, check(env, b_lo)?) {
            (Fact::Le(Term::Const(0), a), Fact::Le(Term::Const(0), b)) => {
                Some(Fact::Le(Term::Const(0), Term::mul(a, b)))
            }
            _ => None,
        },
        Proof::LinearNorm(a, b) => linear_eq(a, b).then(|| Fact::Eq(a.clone(), b.clone())),
        Proof::TDivShrink { a_pos, b_ge2 } => match (check(env, a_pos)?, check(env, b_ge2)?) {
            (Fact::Le(Term::Const(1), a), Fact::Le(Term::Const(2), b)) => {
                Some(Fact::Lt(Term::tdiv(a.clone(), b), a))
            }
            _ => None,
        },
        Proof::TDivNonNeg { a_nn, b_pos } => match (check(env, a_nn)?, check(env, b_pos)?) {
            (Fact::Le(Term::Const(0), a), Fact::Le(Term::Const(1), b)) => {
                Some(Fact::Le(Term::Const(0), Term::tdiv(a, b)))
            }
            _ => None,
        },
        Proof::ContradictionLt { p, goal } => match check(env, p)? {
            Fact::Lt(a, b) if a == b => Some(goal.clone()),
            _ => None,
        },
        Proof::ContradictionEqNe { p_eq, p_ne, goal } => {
            match (check(env, p_eq)?, check(env, p_ne)?) {
                (Fact::Eq(a1, b1), Fact::Ne(a2, b2)) if a1 == a2 && b1 == b2 => Some(goal.clone()),
                _ => None,
            }
        }
        Proof::ContradictionBool { p_t, p_f, goal } => match (check(env, p_t)?, check(env, p_f)?) {
            (Fact::BoolTrue(t1), Fact::BoolFalse(t2)) if t1 == t2 => Some(goal.clone()),
            _ => None,
        },
    }
}

/// Checks `proof` against `env` and verifies that it establishes `expected`.
pub fn check_goal(env: &[Fact], proof: &Proof, expected: &Fact) -> bool {
    check(env, proof).as_ref() == Some(expected)
}

/// S-expression parser matching `formal/CertVectors.lean`'s output format in
/// `formal/vectors/cert.txt`, used by `cli/tests/vectors/lean.rs`.
pub mod sexpr {
    use super::{Fact, Proof, Term};

    #[derive(Debug, PartialEq, Eq)]
    pub enum Verdict {
        Ok(Fact),
        Err,
    }

    pub struct Vector {
        pub id: u32,
        pub name: String,
        pub verdict: Verdict,
        pub env: Vec<Fact>,
        pub proof: Proof,
    }

    pub fn parse_vectors(text: &str) -> Result<Vec<Vector>, String> {
        let mut out = Vec::new();
        for (line_idx, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line_no = line_idx.saturating_add(1);
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 5 {
                return Err(format!(
                    "line {line_no}: expected 5 columns, got {}",
                    cols.len()
                ));
            }
            let id: u32 = cols
                .first()
                .ok_or_else(|| "missing id".to_string())?
                .parse()
                .map_err(|e| format!("line {line_no}: bad id: {e}"))?;
            let name = (*cols.get(1).ok_or_else(|| "missing name".to_string())?).to_string();
            let verdict_str = *cols.get(2).ok_or_else(|| "missing verdict".to_string())?;
            let verdict = if verdict_str == "ERR" {
                Verdict::Err
            } else if let Some(rest) = verdict_str.strip_prefix("OK ") {
                let mut p = Parser::new(rest);
                let f = p.fact()?;
                p.expect_eof()?;
                Verdict::Ok(f)
            } else {
                return Err(format!("line {line_no}: bad verdict `{verdict_str}`"));
            };
            let env_str = *cols.get(3).ok_or_else(|| "missing env".to_string())?;
            let mut ep = Parser::new(env_str);
            ep.expect("(")?;
            let mut env = Vec::new();
            while ep.peek() != Some(")") {
                env.push(ep.fact()?);
            }
            ep.expect(")")?;
            ep.expect_eof()?;

            let proof_str = *cols.get(4).ok_or_else(|| "missing proof".to_string())?;
            let mut pp = Parser::new(proof_str);
            let proof = pp.proof()?;
            pp.expect_eof()?;

            out.push(Vector {
                id,
                name,
                verdict,
                env,
                proof,
            });
        }
        Ok(out)
    }

    struct Parser {
        tokens: Vec<String>,
        pos: usize,
    }

    impl Parser {
        fn new(s: &str) -> Self {
            let padded = s.replace('(', " ( ").replace(')', " ) ");
            let tokens = padded.split_whitespace().map(str::to_string).collect();
            Parser { tokens, pos: 0 }
        }

        fn peek(&self) -> Option<&str> {
            self.tokens.get(self.pos).map(String::as_str)
        }

        fn next(&mut self) -> Result<&str, String> {
            let tok = self
                .tokens
                .get(self.pos)
                .map(String::as_str)
                .ok_or_else(|| "unexpected end of s-expr".to_string())?;
            self.pos = self.pos.saturating_add(1);
            Ok(tok)
        }

        fn expect(&mut self, want: &str) -> Result<(), String> {
            let got = self.next()?;
            if got == want {
                Ok(())
            } else {
                Err(format!("expected `{want}`, got `{got}`"))
            }
        }

        fn expect_eof(&self) -> Result<(), String> {
            if let Some(tok) = self.peek() {
                Err(format!("trailing token `{tok}`"))
            } else {
                Ok(())
            }
        }

        fn int(&mut self) -> Result<i128, String> {
            let t = self.next()?;
            t.parse::<i128>().map_err(|e| format!("bad int `{t}`: {e}"))
        }

        fn nat(&mut self) -> Result<u32, String> {
            let t = self.next()?;
            t.parse::<u32>().map_err(|e| format!("bad nat `{t}`: {e}"))
        }

        fn idx(&mut self) -> Result<usize, String> {
            let t = self.next()?;
            t.parse::<usize>()
                .map_err(|e| format!("bad index `{t}`: {e}"))
        }

        fn term(&mut self) -> Result<Term, String> {
            self.expect("(")?;
            let tag = self.next()?.to_string();
            let t = match tag.as_str() {
                "c" => Term::Const(self.int()?),
                "v" => Term::Var(self.nat()?),
                "add" => Term::add(self.term()?, self.term()?),
                "sub" => Term::sub(self.term()?, self.term()?),
                "mul" => Term::mul(self.term()?, self.term()?),
                "tdiv" => Term::tdiv(self.term()?, self.term()?),
                "app" => {
                    let fn_id = self.nat()?;
                    let mut args = Vec::new();
                    while self.peek() != Some(")") {
                        args.push(self.term()?);
                    }
                    Term::App(fn_id, args)
                }
                other => return Err(format!("unknown term tag `{other}`")),
            };
            self.expect(")")?;
            Ok(t)
        }

        fn fact(&mut self) -> Result<Fact, String> {
            self.expect("(")?;
            let tag = self.next()?.to_string();
            let f = match tag.as_str() {
                "eq" => Fact::Eq(self.term()?, self.term()?),
                "ne" => Fact::Ne(self.term()?, self.term()?),
                "le" => Fact::Le(self.term()?, self.term()?),
                "lt" => Fact::Lt(self.term()?, self.term()?),
                "true" => Fact::BoolTrue(self.term()?),
                "false" => Fact::BoolFalse(self.term()?),
                other => return Err(format!("unknown fact tag `{other}`")),
            };
            self.expect(")")?;
            Ok(f)
        }

        fn proof(&mut self) -> Result<Proof, String> {
            self.expect("(")?;
            let tag = self.next()?.to_string();
            let p = match tag.as_str() {
                "given" => Proof::Given(self.idx()?),
                "refl" => Proof::Refl(self.term()?),
                "sym" => Proof::Sym(Box::new(self.proof()?)),
                "trans_eq" => Proof::TransEq(Box::new(self.proof()?), Box::new(self.proof()?)),
                "cong" => {
                    let fn_id = self.nat()?;
                    let mut args = Vec::new();
                    while self.peek() != Some(")") {
                        args.push(self.proof()?);
                    }
                    Proof::Cong { fn_id, args }
                }
                "subst" => Proof::Subst {
                    eq: Box::new(self.proof()?),
                    target: Box::new(self.proof()?),
                },
                "const_le" => Proof::ConstLe(self.int()?, self.int()?),
                "const_ne" => Proof::ConstNe(self.int()?, self.int()?),
                "eq_to_le" => Proof::EqToLe(Box::new(self.proof()?)),
                "lt_to_le_succ" => Proof::LtToLeSucc(Box::new(self.proof()?)),
                "le_succ_to_lt" => Proof::LeSuccToLt(Box::new(self.proof()?)),
                "lt_to_le" => Proof::LtToLe(Box::new(self.proof()?)),
                "le_ne_to_lt" | "le-ne-to-lt" => {
                    Proof::LeNeToLt(Box::new(self.proof()?), Box::new(self.proof()?))
                }
                "lt_to_ne" => Proof::LtToNe(Box::new(self.proof()?)),
                "ne_sym" => Proof::NeSym(Box::new(self.proof()?)),
                "trans_le" => Proof::TransLe(Box::new(self.proof()?), Box::new(self.proof()?)),
                "trans_lt_le" => Proof::TransLtLe(Box::new(self.proof()?), Box::new(self.proof()?)),
                "trans_le_lt" => Proof::TransLeLt(Box::new(self.proof()?), Box::new(self.proof()?)),
                "add_le" => Proof::AddLe(Box::new(self.proof()?), Box::new(self.proof()?)),
                "mul_const_le" => Proof::MulConstLe {
                    k: self.int()?,
                    inner: Box::new(self.proof()?),
                },
                "mul_non_neg_bounds" => Proof::MulNonNegBounds {
                    a_lo: Box::new(self.proof()?),
                    a_hi: Box::new(self.proof()?),
                    b_lo: Box::new(self.proof()?),
                    b_hi: Box::new(self.proof()?),
                },
                "mul_non_neg" => Proof::MulNonNeg {
                    a_lo: Box::new(self.proof()?),
                    b_lo: Box::new(self.proof()?),
                },
                "linear_norm" => Proof::LinearNorm(self.term()?, self.term()?),
                "tdiv_shrink" => Proof::TDivShrink {
                    a_pos: Box::new(self.proof()?),
                    b_ge2: Box::new(self.proof()?),
                },
                "tdiv_non_neg" => Proof::TDivNonNeg {
                    a_nn: Box::new(self.proof()?),
                    b_pos: Box::new(self.proof()?),
                },
                "contradiction_lt" => Proof::ContradictionLt {
                    p: Box::new(self.proof()?),
                    goal: self.fact()?,
                },
                "contradiction_eq_ne" => Proof::ContradictionEqNe {
                    p_eq: Box::new(self.proof()?),
                    p_ne: Box::new(self.proof()?),
                    goal: self.fact()?,
                },
                "contradiction_bool" => Proof::ContradictionBool {
                    p_t: Box::new(self.proof()?),
                    p_f: Box::new(self.proof()?),
                    goal: self.fact()?,
                },
                other => return Err(format!("unknown proof tag `{other}`")),
            };
            self.expect(")")?;
            Ok(p)
        }
    }
}
