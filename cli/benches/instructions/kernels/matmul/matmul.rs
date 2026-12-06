fn main() {
    let n = 260;
    let a: Vec<i64> = (0..n * n).map(|x| x % 97).collect();
    let b: Vec<i64> = (0..n * n).map(|x| x * 7 % 89).collect();
    let mut acc = 0;
    for i in 0..n {
        for j in 0..n {
            let c: i64 = (0..n).map(|k| a[(i * n + k) as usize] * b[(k * n + j) as usize]).sum();
            acc = (acc + c) % 1_000_000_007;
        }
    }
    println!("{acc}");
}
