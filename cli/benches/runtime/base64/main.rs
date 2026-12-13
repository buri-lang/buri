// base64 from Roc's benchmarks: Roc's encoder (three bytes to a 24-bit word
// to four characters, padding with '=') and decoder, run as Roc's test does
// on "Hello World", then on a 1,000,000-byte generated buffer 200 times;
// the checksum covers the last round's encoded text.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn bits_to_chars(out: &mut String, bits: u32, missing: u32) {
    out.push(ALPHABET[(bits >> 18) as usize] as char);
    out.push(ALPHABET[((bits >> 12) & 63) as usize] as char);
    out.push(if missing >= 2 { '=' } else { ALPHABET[((bits >> 6) & 63) as usize] as char });
    out.push(if missing >= 1 { '=' } else { ALPHABET[(bits & 63) as usize] as char });
}

fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut chunks = bytes.chunks_exact(3);
    for c in &mut chunks {
        bits_to_chars(&mut out, (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32, 0);
    }
    match chunks.remainder() {
        [x, y] => bits_to_chars(&mut out, (*x as u32) << 16 | (*y as u32) << 8, 1),
        [x] => bits_to_chars(&mut out, (*x as u32) << 16, 2),
        _ => {}
    }
    out
}

fn char_bits(c: u8) -> u32 {
    match c {
        b'A'..=b'Z' => (c - b'A') as u32,
        b'a'..=b'z' => (c - b'a') as u32 + 26,
        b'0'..=b'9' => (c - b'0') as u32 + 52,
        b'+' => 62,
        b'/' => 63,
        _ => 0,
    }
}

fn decode(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in s.as_bytes().chunks_exact(4) {
        let bits = char_bits(c[0]) << 18 | char_bits(c[1]) << 12 | char_bits(c[2]) << 6 | char_bits(c[3]);
        out.push((bits >> 16) as u8);
        if c[2] != b'=' {
            out.push((bits >> 8) as u8);
        }
        if c[3] != b'=' {
            out.push(bits as u8);
        }
    }
    out
}

fn main() {
    let e = encode(b"Hello World");
    let d = decode(&e);
    println!("encoded: {e}\ndecoded: {}", String::from_utf8(d).unwrap());

    let n = 1_000_000usize;
    let mut seed: i64 = 42;
    let input: Vec<u8> = (0..n)
        .map(|_| {
            seed = seed * 48271 % 2147483647;
            (seed & 255) as u8
        })
        .collect();
    let (mut a, mut b) = (1u32, 0u32);
    let mut encoded_len = 0usize;
    let mut same = true;
    for round in 0..200 {
        let part = &input[..n - round];
        let enc = encode(part);
        let dec = decode(&enc);
        same &= dec == part;
        encoded_len += enc.len();
        if round == 199 {
            for &c in enc.as_bytes() {
                a = (a + c as u32) % 65521;
                b = (b + a) % 65521;
            }
        }
    }
    println!(
        "encoded bytes: {encoded_len}\nchecksum: {}\nround trip: {}",
        b << 16 | a,
        if same { "ok" } else { "FAILED" }
    );
}
