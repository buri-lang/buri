struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

fn random_dna(rng: &mut Rng) -> Vec<u8> {
    let len = 5000 + rng.next() % 2000;
    (0..len).map(|_| b"acgt"[(rng.next() % 4) as usize]).collect()
}

/// Levenshtein distance with two rolling rows.
fn distance(a: &[u8], b: &[u8], prev: &mut Vec<i32>, cur: &mut Vec<i32>) -> i32 {
    let m = b.len();
    for (j, p) in prev.iter_mut().enumerate().take(m + 1) {
        *p = j as i32;
    }
    for i in 1..=a.len() {
        cur[0] = i as i32;
        for j in 1..=m {
            let mut best = prev[j - 1] + (a[i - 1] != b[j - 1]) as i32;
            if prev[j] + 1 < best {
                best = prev[j] + 1;
            }
            if cur[j - 1] + 1 < best {
                best = cur[j - 1] + 1;
            }
            cur[j] = best;
        }
        std::mem::swap(prev, cur);
    }
    prev[m]
}

fn main() {
    let mut rng = Rng(42);
    let mut prev = vec![0i32; 7001];
    let mut cur = vec![0i32; 7001];
    let mut total = 0i64;
    for round in 0..10 {
        let a = random_dna(&mut rng);
        let b = random_dna(&mut rng);
        let d = distance(&a, &b, &mut prev, &mut cur);
        total += d as i64;
        if round < 3 {
            println!("{} {} {}", a.len(), b.len(), d);
        }
    }
    println!("{}", total);
}
