// rbtree_del from Roc's benchmarks (Koka's rbtree-del): insert keys into a
// functional red-black tree, deleting an earlier key every 4th step, then
// count the true values. The tree is never shared: each step moves nodes
// out of their boxes and builds the result in new boxes.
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

fn mk(color: Color, l: Tree, k: i64, v: bool, r: Tree) -> Tree {
    Some(Box::new(Node { color, l, k, v, r }))
}

fn is_red(t: &Tree) -> bool {
    matches!(t, Some(n) if n.color == Red)
}

fn is_black_node(t: &Tree) -> bool {
    matches!(t, Some(n) if n.color == Black)
}

fn set_color(t: Tree, color: Color) -> Tree {
    t.map(|mut n| {
        n.color = color;
        n
    })
}

fn balance_left(l: Tree, k: i64, v: bool, r: Tree) -> Tree {
    let n = *l?;
    if is_red(&n.l) {
        let x = *n.l.unwrap();
        mk(Red, mk(Black, x.l, x.k, x.v, x.r), n.k, n.v, mk(Black, n.r, k, v, r))
    } else if is_red(&n.r) {
        let x = *n.r.unwrap();
        mk(Red, mk(Black, n.l, n.k, n.v, x.l), x.k, x.v, mk(Black, x.r, k, v, r))
    } else {
        mk(Black, mk(Red, n.l, n.k, n.v, n.r), k, v, r)
    }
}

fn balance_right(l: Tree, k: i64, v: bool, r: Tree) -> Tree {
    let n = *r?;
    if is_red(&n.l) {
        let x = *n.l.unwrap();
        mk(Red, mk(Black, l, k, v, x.l), x.k, x.v, mk(Black, x.r, n.k, n.v, n.r))
    } else if is_red(&n.r) {
        let x = *n.r.unwrap();
        mk(Red, mk(Black, l, k, v, n.l), n.k, n.v, mk(Black, x.l, x.k, x.v, x.r))
    } else {
        mk(Black, l, k, v, mk(Red, n.l, n.k, n.v, n.r))
    }
}

fn ins(t: Tree, kx: i64, vx: bool) -> Tree {
    let Some(n) = t else { return mk(Red, None, kx, vx, None) };
    let Node { color, l: a, k: ky, v: vy, r: b } = *n;
    if color == Red {
        if kx < ky {
            return mk(Red, ins(a, kx, vx), ky, vy, b);
        }
        return mk(Red, a, ky, vy, ins(b, kx, vx));
    }
    if kx < ky {
        if is_red(&a) {
            return balance_left(ins(a, kx, vx), ky, vy, b);
        }
        return mk(Black, ins(a, kx, vx), ky, vy, b);
    }
    if kx > ky {
        if is_red(&b) {
            return balance_right(a, ky, vy, ins(b, kx, vx));
        }
        return mk(Black, a, ky, vy, ins(b, kx, vx));
    }
    mk(Black, a, kx, vx, b)
}

fn insert(t: Tree, k: i64, v: bool) -> Tree {
    if is_red(&t) {
        set_color(ins(t, k, v), Black)
    } else {
        ins(t, k, v)
    }
}

fn make_black(t: Tree) -> (Tree, bool) {
    if is_red(&t) {
        (set_color(t, Black), false)
    } else {
        (t, true)
    }
}

fn rebalance_left(c: Color, l: Tree, k: i64, v: bool, r: Tree) -> (Tree, bool) {
    if is_black_node(&l) {
        return (balance_left(set_color(l, Red), k, v, r), c == Black);
    }
    let x = *l.expect("unreachable");
    (mk(Black, x.l, x.k, x.v, balance_left(set_color(x.r, Red), k, v, r)), false)
}

fn rebalance_right(c: Color, l: Tree, k: i64, v: bool, r: Tree) -> (Tree, bool) {
    if is_black_node(&r) {
        return (balance_right(l, k, v, set_color(r, Red)), c == Black);
    }
    let x = *r.expect("unreachable");
    (mk(Black, balance_right(l, k, v, set_color(x.l, Red)), x.k, x.v, x.r), false)
}

fn del_min(t: Tree) -> ((Tree, bool), i64, bool) {
    let Some(n) = t else { return ((None, false), 0, false) };
    let Node { color: c, l, k, v, r } = *n;
    if l.is_none() {
        let d = if c == Black {
            if r.is_none() { (None, true) } else { (set_color(r, Black), false) }
        } else {
            (r, false)
        };
        return (d, k, v);
    }
    let ((lx, f), kx, vx) = del_min(l);
    let d = if f { rebalance_right(c, lx, k, v, r) } else { (mk(c, lx, k, v, r), false) };
    (d, kx, vx)
}

fn del(t: Tree, k: i64) -> (Tree, bool) {
    let Some(n) = t else { return (None, false) };
    let Node { color: cx, l: lx, k: kx, v: vx, r: rx } = *n;
    if k < kx {
        let (ly, f) = del(lx, k);
        return if f { rebalance_right(cx, ly, kx, vx, rx) } else { (mk(cx, ly, kx, vx, rx), false) };
    }
    if k > kx {
        let (ry, f) = del(rx, k);
        return if f { rebalance_left(cx, lx, kx, vx, ry) } else { (mk(cx, lx, kx, vx, ry), false) };
    }
    if rx.is_none() {
        return if cx == Black { make_black(lx) } else { (lx, false) };
    }
    let ((ry, f), ky, vy) = del_min(rx);
    if f { rebalance_left(cx, lx, ky, vy, ry) } else { (mk(cx, lx, ky, vy, ry), false) }
}

fn delete(t: Tree, k: i64) -> Tree {
    set_color(del(t, k).0, Black)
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
        let n1 = n - 1;
        let t1 = insert(m, n, n % 10 == 0);
        m = if n % 4 == 0 { delete(t1, n1 + (total - n1) / 5) } else { t1 };
    }
    println!("{}", fold_count(&m, 0));
}
