use std::cmp::Reverse;
use std::collections::BinaryHeap;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut h = BinaryHeap::new();
    for _ in 0..1_000_000 {
        h.push(Reverse(rng.next() % 1_000_000_000));
    }
    let mut check = 0i64;
    for i in 0..6_000_000 {
        let Reverse(p) = h.pop().unwrap();
        check = (check * 31 + p) % 1_000_000_007;
        h.push(Reverse(p + rng.next() % 100_000));
        if i % 3 == 0 {
            h.push(Reverse(p + rng.next() % 1_000_000));
        } else if i % 3 == 1 {
            check = (check + h.pop().unwrap().0) % 1_000_000_007;
        }
    }
    let mut last = 0;
    while let Some(Reverse(v)) = h.pop() {
        last = v;
    }
    println!("{} {}", check, last);
}
