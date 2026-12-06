use std::fmt::Write;

fn main() {
    let mut s = String::new();
    for i in 0..1_000_000 {
        write!(s, "{i}").unwrap();
    }
    println!("{}", s.len());
}
