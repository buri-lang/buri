// nqueens from Roc's benchmarks (Koka's nqueens): build every solution as a
// cons list of queen positions, sharing tails between solutions.
use std::rc::Rc;

enum List<T> {
    Nil,
    Cons(T, Rc<List<T>>),
}
use List::*;

fn safe(queen: i64, mut diagonal: i64, mut xs: &List<i64>) -> bool {
    while let Cons(q, t) = xs {
        let q = *q;
        if !(queen != q && queen != q + diagonal && queen != q - diagonal) {
            return false;
        }
        diagonal += 1;
        xs = t;
    }
    true
}

fn append_safe(mut k: i64, soln: &Rc<List<i64>>, mut solns: Rc<List<Rc<List<i64>>>>) -> Rc<List<Rc<List<i64>>>> {
    while k > 0 {
        if safe(k, 1, soln) {
            solns = Rc::new(Cons(Rc::new(Cons(k, soln.clone())), solns));
        }
        k -= 1;
    }
    solns
}

fn extend(n: i64, mut acc: Rc<List<Rc<List<i64>>>>, mut solutions: &List<Rc<List<i64>>>) -> Rc<List<Rc<List<i64>>>> {
    while let Cons(soln, rest) = solutions {
        acc = append_safe(n, soln, acc);
        solutions = rest;
    }
    acc
}

fn find_solutions(n: i64, k: i64) -> Rc<List<Rc<List<i64>>>> {
    if k <= 0 {
        Rc::new(Cons(Rc::new(Nil), Rc::new(Nil)))
    } else {
        let previous = find_solutions(n, k - 1);
        let solutions = extend(n, Rc::new(Nil), &previous);
        drop_list(previous);
        solutions
    }
}

// Drops a long list iteratively; the default recursive drop would overflow the stack.
fn drop_list<T>(mut cur: Rc<List<T>>) {
    while let Ok(Cons(_, next)) = Rc::try_unwrap(cur) {
        cur = next;
    }
}

fn length<T>(mut xs: &List<T>) -> i64 {
    let mut acc = 0;
    while let Cons(_, rest) = xs {
        acc += 1;
        xs = rest;
    }
    acc
}

fn main() {
    let n = 13;
    let solutions = find_solutions(n, n);
    println!("{}", length(&solutions));
    drop_list(solutions);
}
