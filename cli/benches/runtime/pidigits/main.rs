use std::io::{BufWriter, Write};

/// Rabinowitz-Wagon spigot: n digits of pi with plain i64 arithmetic.
fn main() {
    let n: i64 = 10000;
    let len = (n * 10 / 3 + 1) as usize;
    let mut a = vec![2i64; len];
    let mut digits: Vec<u8> = Vec::with_capacity(n as usize + 16);
    let (mut nines, mut predigit) = (0, 0i64);
    for j in 1..=n {
        let mut q = 0i64;
        for i in (1..=len).rev() {
            let x = 10 * a[i - 1] + q * i as i64;
            let d = 2 * i as i64 - 1;
            a[i - 1] = x % d;
            q = x / d;
        }
        a[0] = q % 10;
        q /= 10;
        if q == 9 {
            nines += 1;
        } else if q == 10 {
            digits.push(b'0' + (predigit + 1) as u8);
            digits.extend(std::iter::repeat(b'0').take(nines));
            predigit = 0;
            nines = 0;
        } else {
            if j > 1 {
                digits.push(b'0' + predigit as u8);
            }
            predigit = q;
            digits.extend(std::iter::repeat(b'9').take(nines));
            nines = 0;
        }
    }
    digits.push(b'0' + predigit as u8);
    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    for (k, chunk) in digits.chunks(10).enumerate() {
        out.write_all(chunk).unwrap();
        for _ in chunk.len()..10 {
            out.write_all(b" ").unwrap();
        }
        writeln!(out, "\t:{}", k * 10 + chunk.len()).unwrap();
    }
}
