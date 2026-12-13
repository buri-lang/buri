struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

struct Node {
    key: i64,
    val: i64,
    pri: i64,
    l: Tree,
    r: Tree,
}
type Tree = Option<Box<Node>>;

fn split(t: Tree, key: i64) -> (Tree, Tree) {
    match t {
        None => (None, None),
        Some(mut n) => {
            if n.key < key {
                let (l, r) = split(n.r.take(), key);
                n.r = l;
                (Some(n), r)
            } else {
                let (l, r) = split(n.l.take(), key);
                n.l = r;
                (l, Some(n))
            }
        }
    }
}

fn merge(l: Tree, r: Tree) -> Tree {
    match (l, r) {
        (None, r) => r,
        (l, None) => l,
        (Some(mut a), Some(mut b)) => {
            if a.pri > b.pri {
                a.r = merge(a.r.take(), Some(b));
                Some(a)
            } else {
                b.l = merge(Some(a), b.l.take());
                Some(b)
            }
        }
    }
}

fn insert(t: Tree, mut n: Box<Node>) -> Tree {
    match t {
        None => Some(n),
        Some(mut t) => {
            if n.pri > t.pri {
                let (l, r) = split(Some(t), n.key);
                n.l = l;
                n.r = r;
                Some(n)
            } else {
                if n.key < t.key {
                    t.l = insert(t.l.take(), n);
                } else {
                    t.r = insert(t.r.take(), n);
                }
                Some(t)
            }
        }
    }
}

fn erase(t: Tree, key: i64, found: &mut bool) -> Tree {
    match t {
        None => None,
        Some(mut t) => {
            if t.key == key {
                *found = true;
                merge(t.l.take(), t.r.take())
            } else {
                if key < t.key {
                    t.l = erase(t.l.take(), key, found);
                } else {
                    t.r = erase(t.r.take(), key, found);
                }
                Some(t)
            }
        }
    }
}

fn find(t: &mut Tree, key: i64) -> Option<&mut Node> {
    let mut cur = t.as_deref_mut();
    while let Some(n) = cur {
        if n.key == key {
            return Some(n);
        }
        cur = if key < n.key { n.l.as_deref_mut() } else { n.r.as_deref_mut() };
    }
    None
}

fn walk(t: &Tree, h: &mut i64, n: &mut i64) {
    if let Some(node) = t {
        walk(&node.l, h, n);
        *h = (*h * 31 + node.key + node.val) % 1000000007;
        *n += 1;
        walk(&node.r, h, n);
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut root: Tree = None;
    for _ in 0..1_000_000 {
        let key = rng.next() % 4_000_000;
        let pri = rng.next();
        if let Some(f) = find(&mut root, key) {
            f.val += 1;
            continue;
        }
        let n = Box::new(Node { key, val: 1, pri, l: None, r: None });
        root = insert(root, n);
    }
    let (mut hits, mut sum) = (0i64, 0i64);
    for _ in 0..1_000_000 {
        if let Some(f) = find(&mut root, rng.next() % 4_000_000) {
            hits += 1;
            sum += f.val;
        }
    }
    let mut removed = 0i64;
    for _ in 0..500_000 {
        let mut found = false;
        root = erase(root, rng.next() % 4_000_000, &mut found);
        if found {
            removed += 1;
        }
    }
    let (mut h, mut n) = (0i64, 0i64);
    walk(&root, &mut h, &mut n);
    println!("{} {} {} {} {}", hits, sum, removed, n, h);
}
