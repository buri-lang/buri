const W: usize = 1024;
const H: usize = 1024;

fn main() {
    let mut cur = vec![0u8; W * H];
    let mut next = vec![0u8; W * H];
    let mut seed: i64 = 42;
    for c in cur.iter_mut() {
        seed = seed * 48271 % 2147483647;
        *c = (seed % 10 < 3) as u8;
    }
    for _ in 0..300 {
        for y in 0..H {
            let ym = (y + H - 1) % H;
            let yp = (y + 1) % H;
            for x in 0..W {
                let xm = (x + W - 1) % W;
                let xp = (x + 1) % W;
                let n = cur[ym * W + xm] + cur[ym * W + x] + cur[ym * W + xp] + cur[y * W + xm]
                    + cur[y * W + xp] + cur[yp * W + xm] + cur[yp * W + x] + cur[yp * W + xp];
                next[y * W + x] = (n == 3 || (n == 2 && cur[y * W + x] == 1)) as u8;
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }
    let alive: i64 = cur.iter().map(|&c| c as i64).sum();
    let hash = cur.iter().fold(0i64, |h, &c| (h * 31 + c as i64) % 1_000_000_007);
    println!("{} alive, hash {}", alive, hash);
}
