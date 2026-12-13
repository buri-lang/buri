const IM: i64 = 139968;
const IA: i64 = 3877;
const IC: i64 = 29573;
const WIDTH: usize = 60;

const ALU: &[u8] = b"GGCCGGGCGCGGTGGCTCACGCCTGTAATCCCAGCACTTTGGGAGGCCGAGGCGGGCGGATCACCTGAGGTCAGGAGTTCGAGACCAGCCTGGCCAACATGG\
TGAAACCCCGTCTCTACTAAAAATACAAAAATTAGCCGGGCGTGGTGGCGCGCGCCTGTAATCCCAGCTACTCGGGAGGCTGAGGCAGGAGAATCGCTTGAA\
CCCGGGAGGCGGAGGTTGCAGTGAGCCGAGATCGCGCCACTGCACTCCAGCCTGGGCGACAGAGCGAGACTCCGTCTCAAAAA";

const IUB: [(u8, f64); 15] = [
    (b'a', 0.27), (b'c', 0.12), (b'g', 0.12), (b't', 0.27), (b'B', 0.02), (b'D', 0.02), (b'H', 0.02), (b'K', 0.02),
    (b'M', 0.02), (b'N', 0.02), (b'R', 0.02), (b'S', 0.02), (b'V', 0.02), (b'W', 0.02), (b'Y', 0.02),
];
const HOMO: [(u8, f64); 4] = [(b'a', 0.3029549426680), (b'c', 0.1979883004921), (b'g', 0.1975473066391), (b't', 0.3015094502008)];

struct Rng {
    last: i64,
}

impl Rng {
    fn next(&mut self, max: f64) -> f64 {
        self.last = (self.last * IA + IC) % IM;
        max * self.last as f64 / IM as f64
    }
}

fn repeat_fasta(out: &mut Vec<u8>, header: &str, s: &[u8], mut n: usize) {
    out.extend_from_slice(header.as_bytes());
    let mut pos = 0;
    let mut line = [0u8; WIDTH + 1];
    while n > 0 {
        let m = n.min(WIDTH);
        for c in line[..m].iter_mut() {
            *c = s[pos];
            pos += 1;
            if pos == s.len() {
                pos = 0;
            }
        }
        line[m] = b'\n';
        out.extend_from_slice(&line[..m + 1]);
        n -= m;
    }
}

fn random_fasta(out: &mut Vec<u8>, rng: &mut Rng, header: &str, f: &[(u8, f64)], mut n: usize) {
    out.extend_from_slice(header.as_bytes());
    let mut cum = 0.0;
    let cp: Vec<f64> = f
        .iter()
        .map(|&(_, p)| {
            cum += p;
            cum
        })
        .collect();
    let mut line = [0u8; WIDTH + 1];
    while n > 0 {
        let m = n.min(WIDTH);
        for c in line[..m].iter_mut() {
            let r = rng.next(1.0);
            let mut j = 0;
            while j < f.len() - 1 && r >= cp[j] {
                j += 1;
            }
            *c = f[j].0;
        }
        line[m] = b'\n';
        out.extend_from_slice(&line[..m + 1]);
        n -= m;
    }
}

/// Reverse-complements every sequence of a fasta text, re-wrapped at 60.
fn revcomp(input: &[u8], comp: &[u8; 256]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seq = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let h = i;
        while input[i] != b'\n' {
            i += 1;
        }
        i += 1;
        out.extend_from_slice(&input[h..i]);
        let start = i;
        while i < input.len() && input[i] != b'>' {
            i += 1;
        }
        seq.clear();
        seq.extend(input[start..i].iter().rev().filter(|&&c| c != b'\n').map(|&c| comp[c as usize]));
        for chunk in seq.chunks(WIDTH) {
            out.extend_from_slice(chunk);
            out.push(b'\n');
        }
    }
    out
}

fn hash(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |h, &c| h.wrapping_mul(31).wrapping_add(c as u32))
}

fn main() {
    let mut comp = [0u8; 256];
    for (i, c) in comp.iter_mut().enumerate() {
        *c = i as u8;
    }
    for (&f, &t) in b"ACGTUMRWSYKVHDBN".iter().zip(b"TGCAAKYWSRMBDHVN") {
        comp[f as usize] = t;
        comp[(f - b'A' + b'a') as usize] = t;
    }
    let n = 5_000_000;
    let mut text = Vec::new();
    let mut rng = Rng { last: 42 };
    repeat_fasta(&mut text, ">ONE Homo sapiens alu\n", ALU, 2 * n);
    random_fasta(&mut text, &mut rng, ">TWO IUB ambiguity codes\n", &IUB, 3 * n);
    random_fasta(&mut text, &mut rng, ">THREE Homo sapiens frequency\n", &HOMO, 5 * n);
    println!("input {} bytes, hash {}", text.len(), hash(&text));
    for pass in 1..=4 {
        text = revcomp(&text, &comp);
        println!("pass {}: {} bytes, hash {}", pass, text.len(), hash(&text));
    }
}
