struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

fn main() {
    let mut rng = Rng(42);
    let n = 4_000_000;
    let mut a: Vec<i64> = (0..n).map(|_| rng.next() % 1_000_000_000).collect();
    a.sort_unstable();
    let mut check = 0i64;
    for i in (0..n).step_by(997) {
        check = (check * 31 + a[i]) % 1_000_000_007;
    }
    let m = 1_000_000;
    let mut s: Vec<String> = (0..m)
        .map(|_| {
            let len = 6 + rng.next() % 10;
            (0..len).map(|_| (b'a' + (rng.next() % 26) as u8) as char).collect()
        })
        .collect();
    s.sort_unstable();
    for i in (0..m).step_by(997) {
        check = (check * 31 + s[i].as_bytes()[0] as i64 * 7 + s[i].len() as i64) % 1_000_000_007;
    }
    println!("{} {} {} {} {}", a[0], a[n - 1], s[0], s[m / 2], check);
}
