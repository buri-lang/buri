use std::collections::HashMap;

const IM: i64 = 139968;
const IA: i64 = 3877;
const IC: i64 = 29573;

struct Rng {
    last: i64,
}

impl Rng {
    fn next(&mut self, max: f64) -> f64 {
        self.last = (self.last * IA + IC) % IM;
        max * self.last as f64 / IM as f64
    }
}

/// Generates the fasta ">THREE" sequence for n, uppercased: the RNG first
/// advances past the 3n draws of the ">TWO" section.
fn generate(n: usize) -> Vec<u8> {
    let sym = [b'A', b'C', b'G', b'T'];
    let p = [0.3029549426680, 0.1979883004921, 0.1975473066391, 0.3015094502008];
    let mut cp = [0.0; 4];
    let mut cum = 0.0;
    for i in 0..4 {
        cum += p[i];
        cp[i] = cum;
    }
    let mut rng = Rng { last: 42 };
    for _ in 0..3 * n {
        rng.next(1.0);
    }
    (0..5 * n)
        .map(|_| {
            let r = rng.next(1.0);
            let mut j = 0;
            while j < 3 && r >= cp[j] {
                j += 1;
            }
            sym[j]
        })
        .collect()
}

fn code(c: u8) -> u64 {
    match c {
        b'A' => 0,
        b'C' => 1,
        b'G' => 2,
        _ => 3,
    }
}

fn count(s: &[u8], k: usize) -> HashMap<u64, u32> {
    let mut m = HashMap::new();
    let mask = if k == 32 { !0 } else { (1u64 << (2 * k)) - 1 };
    let mut key = 0u64;
    for (i, &c) in s.iter().enumerate() {
        key = ((key << 2) | code(c)) & mask;
        if i + 1 >= k {
            *m.entry(key).or_insert(0) += 1;
        }
    }
    m
}

fn frequencies(s: &[u8], k: usize) {
    let m = count(s, k);
    let mut items: Vec<(u64, u32)> = m.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let total = (s.len() - k + 1) as f64;
    for (key, c) in items {
        let name: String = (0..k).map(|j| b"ACGT"[((key >> (2 * (k - 1 - j))) & 3) as usize] as char).collect();
        println!("{} {:.3}", name, 100.0 * c as f64 / total);
    }
    println!();
}

fn specific(s: &[u8], pattern: &str) {
    let m = count(s, pattern.len());
    let key = pattern.bytes().fold(0u64, |k, c| (k << 2) | code(c));
    println!("{}\t{}", m.get(&key).copied().unwrap_or(0), pattern);
}

fn main() {
    let s = generate(2_500_000);
    frequencies(&s, 1);
    frequencies(&s, 2);
    for p in ["GGT", "GGTA", "GGTATT", "GGTATTTTAATT", "GGTATTTTAATTTATAGT"] {
        specific(&s, p);
    }
}
