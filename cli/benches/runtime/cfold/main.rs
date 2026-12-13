// cfold from Roc's benchmarks (Koka's cfold): build an expression tree,
// reassociate and constant-fold it, and evaluate both versions.
use std::rc::Rc;

enum Expr {
    Add(Rc<Expr>, Rc<Expr>),
    Mul(Rc<Expr>, Rc<Expr>),
    Val(i64),
    Var(i64),
}
use Expr::*;

fn mk_expr(n: i64, v: i64) -> Rc<Expr> {
    if n == 0 {
        Rc::new(if v == 0 { Var(1) } else { Val(v) })
    } else {
        Rc::new(Add(mk_expr(n - 1, v + 1), mk_expr(n - 1, (v - 1).max(0))))
    }
}

fn append_add(e1: &Rc<Expr>, e2: Rc<Expr>) -> Rc<Expr> {
    match &**e1 {
        Add(a1, a2) => Rc::new(Add(a1.clone(), append_add(a2, e2))),
        _ => Rc::new(Add(e1.clone(), e2)),
    }
}

fn append_mul(e1: &Rc<Expr>, e2: Rc<Expr>) -> Rc<Expr> {
    match &**e1 {
        Mul(a1, a2) => Rc::new(Mul(a1.clone(), append_mul(a2, e2))),
        _ => Rc::new(Mul(e1.clone(), e2)),
    }
}

fn eval(e: &Expr) -> i64 {
    match e {
        Var(_) => 0,
        Val(v) => *v,
        Add(l, r) => eval(l) + eval(r),
        Mul(l, r) => eval(l) * eval(r),
    }
}

fn reassoc(e: &Rc<Expr>) -> Rc<Expr> {
    match &**e {
        Add(e1, e2) => append_add(&reassoc(e1), reassoc(e2)),
        Mul(e1, e2) => append_mul(&reassoc(e1), reassoc(e2)),
        _ => e.clone(),
    }
}

fn const_folding(e: &Rc<Expr>) -> Rc<Expr> {
    match &**e {
        Add(e1, e2) => {
            let x1 = const_folding(e1);
            let x2 = const_folding(e2);
            if let Val(a) = *x1 {
                match &*x2 {
                    Val(b) => return Rc::new(Val(a + b)),
                    Add(l, x) if matches!(**l, Val(_)) => {
                        let Val(b) = **l else { unreachable!() };
                        return Rc::new(Add(Rc::new(Val(a + b)), x.clone()));
                    }
                    Add(x, r) if matches!(**r, Val(_)) => {
                        let Val(b) = **r else { unreachable!() };
                        return Rc::new(Add(Rc::new(Val(a + b)), x.clone()));
                    }
                    _ => {}
                }
            }
            Rc::new(Add(x1, x2))
        }
        Mul(e1, e2) => {
            let x1 = const_folding(e1);
            let x2 = const_folding(e2);
            if let Val(a) = *x1 {
                match &*x2 {
                    Val(b) => return Rc::new(Val(a * b)),
                    Mul(l, x) if matches!(**l, Val(_)) => {
                        let Val(b) = **l else { unreachable!() };
                        return Rc::new(Mul(Rc::new(Val(a * b)), x.clone()));
                    }
                    Mul(x, r) if matches!(**r, Val(_)) => {
                        let Val(b) = **r else { unreachable!() };
                        return Rc::new(Mul(Rc::new(Val(a * b)), x.clone()));
                    }
                    _ => {}
                }
            }
            Rc::new(Mul(x1, x2))
        }
        _ => e.clone(),
    }
}

fn main() {
    let (n, rounds) = (16, 200);
    let (mut unoptimized, mut optimized) = (0, 0);
    for _ in 0..rounds {
        let e = mk_expr(n, 1);
        unoptimized = eval(&e);
        optimized = eval(&const_folding(&reassoc(&e)));
    }
    println!("{unoptimized} & {optimized}");
}
