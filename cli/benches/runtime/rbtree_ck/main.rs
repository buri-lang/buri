// rbtree_ck from Roc's benchmarks (Koka's rbtree-ck): insert n keys into a
// persistent red-black tree, keeping every 5th version alive, then count
// the true values in the final tree.
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq)]
enum Color {
    Red,
    Black,
}
use Color::*;

struct Node {
    color: Color,
    l: Tree,
    k: i64,
    v: bool,
    r: Tree,
}
type Tree = Option<Rc<Node>>;

fn mk(color: Color, l: Tree, k: i64, v: bool, r: Tree) -> Tree {
    Some(Rc::new(Node { color, l, k, v, r }))
}

fn is_red(t: &Tree) -> bool {
    matches!(t, Some(n) if n.color == Red)
}

fn balance1(kv: i64, vv: bool, t: Tree, tree2: Tree) -> Tree {
    let n = tree2.unwrap();
    if is_red(&n.l) {
        let l = n.l.as_ref().unwrap();
        mk(Red, mk(Black, l.l.clone(), l.k, l.v, l.r.clone()), n.k, n.v, mk(Black, n.r.clone(), kv, vv, t))
    } else if is_red(&n.r) {
        let r = n.r.as_ref().unwrap();
        mk(Red, mk(Black, n.l.clone(), n.k, n.v, r.l.clone()), r.k, r.v, mk(Black, r.r.clone(), kv, vv, t))
    } else {
        mk(Black, mk(Red, n.l.clone(), n.k, n.v, n.r.clone()), kv, vv, t)
    }
}

fn balance2(t: Tree, kv: i64, vv: bool, tree2: Tree) -> Tree {
    let n = tree2.unwrap();
    if is_red(&n.l) {
        let l = n.l.as_ref().unwrap();
        mk(Red, mk(Black, t, kv, vv, l.l.clone()), l.k, l.v, mk(Black, l.r.clone(), n.k, n.v, n.r.clone()))
    } else if is_red(&n.r) {
        let r = n.r.as_ref().unwrap();
        mk(Red, mk(Black, t, kv, vv, n.l.clone()), n.k, n.v, mk(Black, r.l.clone(), r.k, r.v, r.r.clone()))
    } else {
        mk(Black, t, kv, vv, mk(Red, n.l.clone(), n.k, n.v, n.r.clone()))
    }
}

fn ins(t: &Tree, kx: i64, vx: bool) -> Tree {
    let Some(n) = t else { return mk(Red, None, kx, vx, None) };
    let (a, ky, vy, b) = (&n.l, n.k, n.v, &n.r);
    if n.color == Red {
        if kx < ky {
            return mk(Red, ins(a, kx, vx), ky, vy, b.clone());
        }
        return mk(Red, a.clone(), ky, vy, ins(b, kx, vx));
    }
    if kx < ky {
        if is_red(a) {
            return balance1(ky, vy, b.clone(), ins(a, kx, vx));
        }
        return mk(Black, ins(a, kx, vx), ky, vy, b.clone());
    }
    if ky < kx {
        if is_red(b) {
            return balance2(a.clone(), ky, vy, ins(b, kx, vx));
        }
        return mk(Black, a.clone(), ky, vy, ins(b, kx, vx));
    }
    mk(Black, a.clone(), kx, vx, b.clone())
}

fn insert(t: &Tree, k: i64, v: bool) -> Tree {
    let r = ins(t, k, v);
    if is_red(t) {
        let n = r.unwrap();
        mk(Black, n.l.clone(), n.k, n.v, n.r.clone())
    } else {
        r
    }
}

fn fold_count(mut t: &Tree, mut acc: i64) -> i64 {
    while let Some(n) = t {
        acc = fold_count(&n.l, acc) + n.v as i64;
        t = &n.r;
    }
    acc
}

fn main() {
    let total: i64 = 1_000_000;
    let freq = 5;
    let mut m: Tree = None;
    let mut versions: Vec<Tree> = Vec::new();
    for n in (1..=total).rev() {
        let m1 = insert(&m, n, n % 10 == 0);
        if n % freq == 0 {
            versions.push(m1.clone());
        }
        m = m1;
    }
    versions.push(m);
    println!("{}", fold_count(versions.last().unwrap(), 0));
}
