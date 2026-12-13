struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const W: i64 = 2000;
const H: i64 = 2000;

fn main() {
    let mut rng = Rng(42);
    let n = (W * H) as usize;
    let mut wall: Vec<bool> = (0..n).map(|_| rng.next() % 100 < 30).collect();
    let mut dist = vec![-1i32; n];
    let mut queue = vec![0i32; n];
    let dirs = [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)];
    let mut check = 0i64;
    for round in 0..12 {
        let start = (rng.next() % (W * H)) as usize;
        wall[start] = false;
        dist.fill(-1);
        let (mut head, mut tail) = (0usize, 0usize);
        dist[start] = 0;
        queue[tail] = start as i32;
        tail += 1;
        let (mut reached, mut total, mut far) = (0i64, 0i64, 0i64);
        while head < tail {
            let at = queue[head] as i64;
            head += 1;
            let (x, y, d) = (at % W, at / W, dist[at as usize]);
            reached += 1;
            total += d as i64;
            far = far.max(d as i64);
            for &(dx, dy) in &dirs {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || nx >= W || ny < 0 || ny >= H {
                    continue;
                }
                let nb = (ny * W + nx) as usize;
                if wall[nb] || dist[nb] >= 0 {
                    continue;
                }
                dist[nb] = d + 1;
                queue[tail] = nb as i32;
                tail += 1;
            }
        }
        check = (check * 31 + reached * 7 + total + far) % 1_000_000_007;
        if round == 0 {
            println!("{} {} {}", reached, total, far);
        }
    }
    println!("{}", check);
}
