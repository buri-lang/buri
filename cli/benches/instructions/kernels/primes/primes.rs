fn is_prime(n: i64) -> bool {
    let mut d = 3;
    while d * d <= n {
        if n % d == 0 {
            return false;
        }
        d += 2;
    }
    true
}

fn main() {
    let found = 1 + (3..2_000_000).step_by(2).filter(|&n| is_prime(n)).count();
    println!("{found}");
}
