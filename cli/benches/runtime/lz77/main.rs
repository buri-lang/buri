const INPUT: usize = 16 * 1024 * 1024;
const HASH_BITS: u32 = 15;
const WINDOW: usize = 65535;
const MIN_MATCH: usize = 4;
const MAX_MATCH: usize = 258;
const CHAIN: usize = 16;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

fn put_varint(out: &mut Vec<u8>, mut v: usize) {
    while v >= 0x80 {
        out.push((v | 0x80) as u8);
        v >>= 7;
    }
    out.push(v as u8);
}

fn hash4(p: &[u8]) -> usize {
    let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    (v.wrapping_mul(2654435761) >> (32 - HASH_BITS)) as usize
}

fn compress(input: &[u8]) -> Vec<u8> {
    let n = input.len();
    let mut head = vec![-1i32; 1 << HASH_BITS];
    let mut prev = vec![0i32; 65536];
    let mut out = Vec::new();
    let mut i = 0;
    let mut lit_start = 0;
    while i < n {
        let mut best = 0;
        let mut best_off = 0;
        if i + MIN_MATCH <= n {
            let h = hash4(&input[i..]);
            let mut cand = head[h] as i64;
            let limit = (n - i).min(MAX_MATCH);
            let mut depth = 0;
            while depth < CHAIN && cand >= 0 && i - cand as usize <= WINDOW {
                let c = cand as usize;
                let mut len = 0;
                while len < limit && input[c + len] == input[i + len] {
                    len += 1;
                }
                if len > best {
                    best = len;
                    best_off = i - c;
                }
                let next = prev[c & 0xFFFF] as i64;
                if next >= cand {
                    break;
                }
                cand = next;
                depth += 1;
            }
        }
        if best >= MIN_MATCH {
            put_varint(&mut out, i - lit_start);
            out.extend_from_slice(&input[lit_start..i]);
            put_varint(&mut out, best);
            out.push(best_off as u8);
            out.push((best_off >> 8) as u8);
            let end = i + best;
            while i < end {
                if i + MIN_MATCH <= n {
                    let h = hash4(&input[i..]);
                    prev[i & 0xFFFF] = head[h];
                    head[h] = i as i32;
                }
                i += 1;
            }
            lit_start = i;
        } else {
            if i + MIN_MATCH <= n {
                let h = hash4(&input[i..]);
                prev[i & 0xFFFF] = head[h];
                head[h] = i as i32;
            }
            i += 1;
        }
    }
    put_varint(&mut out, n - lit_start);
    out.extend_from_slice(&input[lit_start..]);
    put_varint(&mut out, 0);
    out
}

fn get_varint(p: &[u8], pos: &mut usize) -> usize {
    let mut v = 0;
    let mut shift = 0;
    loop {
        let b = p[*pos];
        *pos += 1;
        v |= ((b & 0x7F) as usize) << shift;
        if b < 0x80 {
            return v;
        }
        shift += 7;
    }
}

fn decompress(c: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        let lits = get_varint(c, &mut pos);
        out.extend_from_slice(&c[pos..pos + lits]);
        pos += lits;
        let len = get_varint(c, &mut pos);
        if len == 0 {
            return out;
        }
        let off = c[pos] as usize | (c[pos + 1] as usize) << 8;
        pos += 2;
        let from = out.len() - off;
        for k in 0..len {
            let b = out[from + k];
            out.push(b);
        }
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut vocab: Vec<Vec<u8>> = Vec::new();
    for _ in 0..200 {
        let len = 3 + rng.next() % 6;
        let word = (0..len).map(|_| b'a' + (rng.next() % 26) as u8).collect();
        vocab.push(word);
    }
    let mut input: Vec<u8> = Vec::new();
    while input.len() < INPUT {
        if rng.next() % 50 == 0 {
            let k = 1 + rng.next() % 8;
            for _ in 0..k {
                input.push((rng.next() % 256) as u8);
            }
        } else {
            let w = (rng.next() % 200) as usize;
            input.extend_from_slice(&vocab[w]);
            input.push(if rng.next() % 10 == 0 { b'\n' } else { b' ' });
        }
    }
    input.truncate(INPUT);

    let mut h: u64 = 14695981039346656037;
    let mut total = 0;
    let mut ok = true;
    for round in 0..3 {
        input[round * 1000003] ^= 0x55;
        let c = compress(&input);
        let d = decompress(&c);
        ok = ok && d == input;
        for &b in &c {
            h ^= b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        total += c.len();
    }
    println!(
        "input {} compressed {} hash {} roundtrip {}",
        input.len(),
        total,
        h,
        if ok { "ok" } else { "MISMATCH" }
    );
}
