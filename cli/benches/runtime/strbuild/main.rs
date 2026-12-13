use std::fmt::Write;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const LINES: i64 = 2_000_000;

fn main() {
    let mut rng = Rng(42);
    let mut s = String::new();
    for i in 0..LINES {
        let r = rng.next();
        writeln!(s, "row {}: key{} -> {} ({})", i, r % 1000, r, if r % 2 != 0 { "odd" } else { "even" }).unwrap();
    }
    let t = s.replace(" -> ", " => ");
    let u = t.replace("(even)", "[EVEN]");
    let mut h: u64 = 14695981039346656037;
    let mut lines = 0i64;
    for &b in u.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
        lines += (b == b'\n') as i64;
    }
    println!("{} {} {} lines {} hash {}", s.len(), t.len(), u.len(), lines, h);
}
