fn main() {
    let n: usize = 4000;
    let row_bytes = (n + 7) / 8;
    let mut bits = vec![0u8; row_bytes * n];
    for y in 0..n {
        let ci = 2.0 * y as f64 / n as f64 - 1.0;
        for x in 0..n {
            let cr = 2.0 * x as f64 / n as f64 - 1.5;
            let (mut zr, mut zi, mut tr, mut ti) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            let mut i = 0;
            while i < 50 && tr + ti <= 4.0 {
                zi = 2.0 * zr * zi + ci;
                zr = tr - ti + cr;
                tr = zr * zr;
                ti = zi * zi;
                i += 1;
            }
            if tr + ti <= 4.0 {
                bits[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let mut hash: i64 = 0;
    let mut ones: i64 = 0;
    for &b in &bits {
        hash = (hash * 31 + b as i64) % 1_000_000_007;
        ones += b.count_ones() as i64;
    }
    println!("P4 {} {}\n{} {}", n, n, ones, hash);
}
