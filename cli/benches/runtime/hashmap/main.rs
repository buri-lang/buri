use std::collections::HashMap;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut m: HashMap<i64, i64> = HashMap::new();
    for _ in 0..4_000_000 {
        let k = rng.next() % 1_000_000;
        *m.entry(k).or_insert(0) += 1;
    }
    let after_insert = m.len();
    let (mut sum, mut hits) = (0i64, 0i64);
    for _ in 0..4_000_000 {
        let k = rng.next() % 2_000_000;
        if let Some(v) = m.get(&k) {
            sum += v;
            hits += 1;
        }
    }
    let mut removed = 0i64;
    for k in (0..1_000_000i64).step_by(3) {
        if m.remove(&k).is_some() {
            removed += 1;
        }
    }
    let mut rest = 0i64;
    for k in 0..1_000_000i64 {
        if let Some(v) = m.get(&k) {
            rest += v * (k % 7);
        }
    }
    println!("{} {} {} {} {} {}", after_insert, hits, sum, removed, m.len(), rest);
}
