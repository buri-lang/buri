use std::cmp::Reverse;
use std::collections::BinaryHeap;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const V: usize = 1_000_000;
const DEG: usize = 5;
const SHIFT: i64 = 21; // heap entries pack (dist << SHIFT) | node

fn main() {
    let mut rng = Rng(42);
    let mut to = vec![0i32; V * DEG];
    let mut w = vec![0i32; V * DEG];
    for e in 0..V * DEG {
        to[e] = (rng.next() % V as i64) as i32;
        w[e] = (1 + rng.next() % 1000) as i32;
    }
    let mut dist = vec![i64::MAX; V];
    let mut h = BinaryHeap::new();
    let mut check = 0i64;
    for src in 0..3 {
        dist.fill(i64::MAX);
        let s = src * 333_333;
        dist[s] = 0;
        h.push(Reverse(s as i64));
        while let Some(Reverse(top)) = h.pop() {
            let (d, u) = (top >> SHIFT, (top & ((1 << SHIFT) - 1)) as usize);
            if d > dist[u] {
                continue;
            }
            for e in u * DEG..(u + 1) * DEG {
                let nd = d + w[e] as i64;
                let v = to[e] as usize;
                if nd < dist[v] {
                    dist[v] = nd;
                    h.push(Reverse((nd << SHIFT) | v as i64));
                }
            }
        }
        let (mut reached, mut total, mut far) = (0i64, 0i64, 0i64);
        for &d in &dist {
            if d != i64::MAX {
                reached += 1;
                total += d;
                far = far.max(d);
            }
        }
        println!("{} {} {}", reached, total, far);
        check = (check * 31 + total) % 1_000_000_007;
    }
    println!("{}", check);
}
