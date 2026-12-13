// rbtree, Koka's rbtree benchmark as Roc's rbtree-ck writes its insert:
// insert 4,200,000 keys into a functional red-black tree, then count the
// true values. The tree is never shared, so each step takes its nodes by
// value and rebuilds the result out of the same boxes.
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
type Tree = Option<Box<Node>>;

fn is_red(t: &Tree) -> bool {
    matches!(t, Some(n) if n.color == Red)
}

// `top` is the black node being rebuilt with its left side taken out;
// `t2` is the new left subtree.
fn balance1(mut top: Box<Node>, mut t2: Box<Node>) -> Box<Node> {
    if is_red(&t2.l) {
        let mut l = t2.l.take().unwrap();
        l.color = Black;
        top.l = t2.r.take();
        top.color = Black;
        t2.color = Red;
        t2.l = Some(l);
        t2.r = Some(top);
        t2
    } else if is_red(&t2.r) {
        let mut r = t2.r.take().unwrap();
        t2.r = r.l.take();
        t2.color = Black;
        top.l = r.r.take();
        top.color = Black;
        r.color = Red;
        r.l = Some(t2);
        r.r = Some(top);
        r
    } else {
        t2.color = Red;
        top.l = Some(t2);
        top.color = Black;
        top
    }
}

// `top` is the black node being rebuilt with its right side taken out;
// `t2` is the new right subtree.
fn balance2(mut top: Box<Node>, mut t2: Box<Node>) -> Box<Node> {
    if is_red(&t2.l) {
        let mut l = t2.l.take().unwrap();
        top.r = l.l.take();
        top.color = Black;
        t2.l = l.r.take();
        t2.color = Black;
        l.color = Red;
        l.l = Some(top);
        l.r = Some(t2);
        l
    } else if is_red(&t2.r) {
        let mut r = t2.r.take().unwrap();
        r.color = Black;
        top.r = t2.l.take();
        top.color = Black;
        t2.color = Red;
        t2.l = Some(top);
        t2.r = Some(r);
        t2
    } else {
        t2.color = Red;
        top.r = Some(t2);
        top.color = Black;
        top
    }
}

fn ins(t: Tree, kx: i64, vx: bool) -> Box<Node> {
    let Some(mut n) = t else {
        return Box::new(Node { color: Red, l: None, k: kx, v: vx, r: None });
    };
    if n.color == Red {
        if kx < n.k {
            n.l = Some(ins(n.l.take(), kx, vx));
        } else {
            n.r = Some(ins(n.r.take(), kx, vx));
        }
        return n;
    }
    if kx < n.k {
        if is_red(&n.l) {
            let a = ins(n.l.take(), kx, vx);
            return balance1(n, a);
        }
        n.l = Some(ins(n.l.take(), kx, vx));
        return n;
    }
    if n.k < kx {
        if is_red(&n.r) {
            let b = ins(n.r.take(), kx, vx);
            return balance2(n, b);
        }
        n.r = Some(ins(n.r.take(), kx, vx));
        return n;
    }
    n.k = kx;
    n.v = vx;
    n
}

fn insert(t: Tree, k: i64, v: bool) -> Tree {
    let red = is_red(&t);
    let mut r = ins(t, k, v);
    if red {
        r.color = Black;
    }
    Some(r)
}

fn fold_count(mut t: &Tree, mut acc: i64) -> i64 {
    while let Some(n) = t {
        acc = fold_count(&n.l, acc) + n.v as i64;
        t = &n.r;
    }
    acc
}

fn main() {
    let total: i64 = 4_200_000;
    let mut m: Tree = None;
    for n in (1..=total).rev() {
        m = insert(m, n, n % 10 == 0);
    }
    println!("{}", fold_count(&m, 0));
}
