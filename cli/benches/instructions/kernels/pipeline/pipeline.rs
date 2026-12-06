fn main() {
    let xs: Vec<i64> = (0..20_000).collect();
    let mut acc = 0;
    for k in (1..=500).rev() {
        let s: i64 = xs
            .iter()
            .map(|x| x * 3 + k)
            .filter(|x| x % 2 == 0)
            .map(|x| x / 2 + 1)
            .sum();
        acc = (acc + s) % 1_000_000_007;
    }
    println!("{acc}");
}
