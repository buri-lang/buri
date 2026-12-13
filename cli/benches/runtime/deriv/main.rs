// deriv from Roc's benchmarks (Koka's deriv): repeatedly differentiate
// x^x symbolically, simplifying as the tree is built, and count its nodes.
use std::rc::Rc;

enum Expr {
    Val(i64),
    Var(String),
    Add(E, E),
    Mul(E, E),
    Pow(E, E),
    Ln(E),
}
type E = Rc<Expr>;
use Expr::*;

fn val(n: i64) -> E {
    Rc::new(Val(n))
}

fn is_val(e: &E, n: i64) -> bool {
    matches!(**e, Val(m) if m == n)
}

fn pown(a: i64, n: i64) -> i64 {
    match n {
        0 => 1,
        1 => a,
        _ => {
            let b = pown(a, n / 2);
            b * b * if n % 2 == 0 { 1 } else { a }
        }
    }
}

fn add(a: E, b: E) -> E {
    match (&*a, &*b) {
        (Val(n), Val(m)) => val(n + m),
        (Val(0), _) => b,
        (_, Val(0)) => a,
        (_, Val(_)) => add(b, a),
        (Val(n), Add(l, f)) if matches!(**l, Val(_)) => {
            let Val(m) = **l else { unreachable!() };
            add(val(n + m), f.clone())
        }
        (_, Add(l, g)) if matches!(**l, Val(_)) => add(l.clone(), add(a.clone(), g.clone())),
        (Add(f, g), _) => add(f.clone(), add(g.clone(), b)),
        _ => Rc::new(Add(a, b)),
    }
}

fn mul(a: E, b: E) -> E {
    match (&*a, &*b) {
        (Val(n), Val(m)) => val(n * m),
        (Val(0), _) | (_, Val(0)) => val(0),
        (Val(1), _) => b,
        (_, Val(1)) => a,
        (_, Val(_)) => mul(b, a),
        (Val(n), Mul(l, f)) if matches!(**l, Val(_)) => {
            let Val(m) = **l else { unreachable!() };
            mul(val(n * m), f.clone())
        }
        (_, Mul(l, g)) if matches!(**l, Val(_)) => mul(l.clone(), mul(a.clone(), g.clone())),
        (Mul(f, g), _) => mul(f.clone(), mul(g.clone(), b)),
        _ => Rc::new(Mul(a, b)),
    }
}

fn pow(a: E, b: E) -> E {
    match (&*a, &*b) {
        (Val(m), Val(n)) => val(pown(*m, *n)),
        (_, Val(0)) => val(1),
        (_, Val(1)) => a,
        (Val(0), _) => val(0),
        _ => Rc::new(Pow(a, b)),
    }
}

fn ln(f: E) -> E {
    if is_val(&f, 1) {
        val(0)
    } else {
        Rc::new(Ln(f))
    }
}

fn d(x: &str, e: &E) -> E {
    match &**e {
        Val(_) => val(0),
        Var(y) => val(if x == y { 1 } else { 0 }),
        Add(f, g) => add(d(x, f), d(x, g)),
        Mul(f, g) => add(mul(f.clone(), d(x, g)), mul(g.clone(), d(x, f))),
        Pow(f, g) => mul(
            pow(f.clone(), g.clone()),
            add(
                mul(mul(g.clone(), d(x, f)), pow(f.clone(), val(-1))),
                mul(ln(f.clone()), d(x, g)),
            ),
        ),
        Ln(f) => mul(d(x, f), pow(f.clone(), val(-1))),
    }
}

fn count(e: &Expr) -> i64 {
    match e {
        Val(_) | Var(_) => 1,
        Add(f, g) | Mul(f, g) | Pow(f, g) => count(f) + count(g),
        Ln(f) => count(f),
    }
}

fn main() {
    let n = 10;
    let x = Rc::new(Var("x".to_string()));
    let mut f = pow(x.clone(), x);
    for i in 0..n {
        f = d("x", &f);
        println!("{} count: {}", i + 1, count(&f));
    }
}
