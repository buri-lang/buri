use std::collections::HashMap;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const CAP: usize = 100_000;

struct Lru {
    keys: Vec<i64>,
    vals: Vec<i64>,
    prev: Vec<i32>,
    next: Vec<i32>,
    head: i32,
    tail: i32,
}

impl Lru {
    fn unlink(&mut self, e: i32) {
        let (p, n) = (self.prev[e as usize], self.next[e as usize]);
        if p >= 0 { self.next[p as usize] = n } else { self.head = n }
        if n >= 0 { self.prev[n as usize] = p } else { self.tail = p }
    }
    fn push_front(&mut self, e: i32) {
        self.prev[e as usize] = -1;
        self.next[e as usize] = self.head;
        if self.head >= 0 { self.prev[self.head as usize] = e } else { self.tail = e }
        self.head = e;
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut map: HashMap<i64, i32> = HashMap::new();
    let mut l = Lru { keys: Vec::with_capacity(CAP), vals: Vec::with_capacity(CAP),
        prev: vec![-1; CAP], next: vec![-1; CAP], head: -1, tail: -1 };
    let (mut hits, mut misses, mut check) = (0i64, 0i64, 0i64);
    for _ in 0..6_000_000 {
        let key = rng.next() % 200_000;
        if let Some(&e) = map.get(&key) {
            hits += 1;
            check = (check + l.vals[e as usize]) % 1_000_000_007;
            l.vals[e as usize] += 1;
            l.unlink(e);
            l.push_front(e);
        } else {
            misses += 1;
            let e = if l.keys.len() < CAP {
                l.keys.push(key);
                l.vals.push(key % 1000);
                (l.keys.len() - 1) as i32
            } else {
                let e = l.tail;
                l.unlink(e);
                map.remove(&l.keys[e as usize]);
                l.keys[e as usize] = key;
                l.vals[e as usize] = key % 1000;
                e
            };
            l.push_front(e);
            map.insert(key, e);
        }
    }
    let (mut order, mut n, mut e) = (0i64, 0, l.head);
    while e >= 0 && n < 1000 {
        order = (order * 31 + l.keys[e as usize]) % 1_000_000_007;
        e = l.next[e as usize];
        n += 1;
    }
    println!("{} {} {} {}", hits, misses, check, order);
}
