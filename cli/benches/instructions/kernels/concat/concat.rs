fn main() {
    let mut s = String::new();
    for _ in 0..3_000_000 {
        s.push_str("ab");
    }
    println!("{}", s.len());
}
