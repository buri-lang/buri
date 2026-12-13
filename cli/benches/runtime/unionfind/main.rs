struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const N: usize = 4_000_000;

struct Dsu {
    parent: Vec<i32>,
    size: Vec<i32>,
}

impl Dsu {
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] as usize != x {
            let gp = self.parent[self.parent[x] as usize];
            self.parent[x] = gp;
            x = gp as usize;
        }
        x
    }
    fn unite(&mut self, a: usize, b: usize) -> bool {
        let (mut a, mut b) = (self.find(a), self.find(b));
        if a == b {
            return false;
        }
        if self.size[a] < self.size[b] {
            std::mem::swap(&mut a, &mut b);
        }
        self.parent[b] = a as i32;
        self.size[a] += self.size[b];
        true
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut d = Dsu { parent: (0..N as i32).collect(), size: vec![1; N] };
    let (mut components, mut same, mut check) = (N as i64, 0i64, 0i64);
    for _ in 0..4 {
        for _ in 0..1_000_000 {
            let a = (rng.next() % N as i64) as usize;
            let b = (rng.next() % N as i64) as usize;
            if d.unite(a, b) {
                components -= 1;
            }
        }
        for _ in 0..2_000_000 {
            let a = (rng.next() % N as i64) as usize;
            let b = (rng.next() % N as i64) as usize;
            if d.find(a) == d.find(b) {
                same += 1;
            }
        }
        check = (check * 31 + components) % 1_000_000_007;
    }
    let mut largest = 0;
    for i in 0..N {
        if d.parent[i] as usize == i && d.size[i] > largest {
            largest = d.size[i];
        }
    }
    println!("{} {} {} {}", components, same, largest, check);
}
