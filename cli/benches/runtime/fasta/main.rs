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

/// The output sink: a buffer that is hashed whenever it fills.
struct Sink {
    buf: Vec<u8>,
    hash: u32,
    total: u64,
}

impl Sink {
    fn flush(&mut self) {
        for &b in &self.buf {
            self.hash = self.hash.wrapping_mul(31).wrapping_add(b as u32);
        }
        self.total += self.buf.len() as u64;
        self.buf.clear();
    }
    fn put(&mut self, s: &[u8]) {
        if self.buf.len() + s.len() > 65536 {
            self.flush();
        }
        self.buf.extend_from_slice(s);
    }
}

fn repeat_fasta(out: &mut Sink, header: &str, s: &[u8], mut n: usize) {
    out.put(header.as_bytes());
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
        out.put(&line[..m + 1]);
        n -= m;
    }
}

fn random_fasta(out: &mut Sink, rng: &mut Rng, header: &str, f: &[(u8, f64)], mut n: usize) {
    out.put(header.as_bytes());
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
        out.put(&line[..m + 1]);
        n -= m;
    }
}

fn main() {
    let n = 10_000_000;
    let mut out = Sink { buf: Vec::with_capacity(65536), hash: 0, total: 0 };
    let mut rng = Rng { last: 42 };
    repeat_fasta(&mut out, ">ONE Homo sapiens alu\n", ALU, 2 * n);
    random_fasta(&mut out, &mut rng, ">TWO IUB ambiguity codes\n", &IUB, 3 * n);
    random_fasta(&mut out, &mut rng, ">THREE Homo sapiens frequency\n", &HOMO, 5 * n);
    out.flush();
    println!("{} bytes, hash {}", out.total, out.hash);
}
